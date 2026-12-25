//! Path extraction from PDF content streams.
//!
//! This module provides the `PathExtractor` type for extracting vector graphics
//! (paths) from PDF content streams.
//!
//! # PDF Path Operations
//!
//! PDF paths are constructed using a sequence of operators:
//! - `m` (MoveTo): Begin a new subpath
//! - `l` (LineTo): Add a line segment
//! - `c`, `v`, `y` (CurveTo variants): Add Bezier curve segments
//! - `re` (Rectangle): Add a rectangle as a complete subpath
//! - `h` (ClosePath): Close the current subpath
//!
//! Paths are then painted using:
//! - `S` (Stroke): Stroke the path
//! - `f`, `F`, `f*` (Fill): Fill the path
//! - `B`, `B*`, `b`, `b*`: Fill and stroke
//! - `n` (EndPath): End path without painting (used with clipping)
//!
//! # Example
//!
//! ```ignore
//! use xberg_native_pdf::extractors::paths::PathExtractor;
//!
//! let mut extractor = PathExtractor::new();
//!
//! // Process path construction operators
//! extractor.move_to(100.0, 100.0);
//! extractor.line_to(200.0, 100.0);
//! extractor.line_to(200.0, 200.0);
//! extractor.close_path();
//!
//! // Finalize with a painting operator
//! extractor.stroke();
//!
//! // Get extracted paths
//! let paths = extractor.finish();
//! ```

use crate::cache::MutexExt;
use crate::content::graphics_state::{GraphicsState, Matrix};
use crate::elements::{LineCap, LineJoin, PathContent, PathOperation, path_operations_bbox};
use crate::geometry::{Point, Rect};
use crate::layout::Color;

/// Active clipping region in page space for [`PathExtractor`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ClipRegion {
    /// No clipping path active.
    Unclipped,
    /// Intersected bounding box of all active clipping paths.
    Rect(Rect),
    /// Disjoint clipping paths produced an empty region; nothing is visible.
    Empty,
}

impl ClipRegion {
    fn intersect_with(self, clip: Rect) -> Self {
        // A clip that encloses no area hides everything painted after it. ~keep
        if !(clip.width > 0.0 && clip.height > 0.0) {
            return Self::Empty;
        }
        match self {
            Self::Unclipped => Self::Rect(clip),
            Self::Rect(existing) => match clip_bbox(existing, clip) {
                Some(rect) => Self::Rect(rect),
                None => Self::Empty,
            },
            Self::Empty => Self::Empty,
        }
    }

    fn key_bits(self) -> Option<Option<[u32; 4]>> {
        match self {
            Self::Unclipped => None,
            Self::Empty => Some(None),
            Self::Rect(r) => Some(Some([
                r.x.to_bits(),
                r.y.to_bits(),
                r.width.to_bits(),
                r.height.to_bits(),
            ])),
        }
    }
}

/// Rendered bbox grown for miter spikes. The miter limit is not tracked, so a mitered stroke is
/// tested at the PDF default limit of 10; keeping a path that just misses is safe, dropping a
/// visible one is not.
fn miter_reach_bbox(path: &PathContent) -> Rect {
    let rendered = path.rendered_bbox();
    let segments = path
        .operations
        .iter()
        .filter(|op| matches!(op, PathOperation::LineTo(..) | PathOperation::CurveTo(..)))
        .count();
    let has_join = segments > 1
        || path
            .operations
            .iter()
            .any(|op| matches!(op, PathOperation::Rectangle(..) | PathOperation::ClosePath));
    if path.line_join != LineJoin::Miter || !has_join {
        return rendered;
    }
    let grow = path.stroke_width * 0.5 * 9.0;
    Rect::new(
        rendered.x - grow,
        rendered.y - grow,
        rendered.width + 2.0 * grow,
        rendered.height + 2.0 * grow,
    )
}

/// Intersect `bbox` with `clip`, preserving zero-width/zero-height lines that lie on or inside
/// `clip` while rejecting positive-area rectangles that only touch at an edge.
fn clip_bbox(bbox: Rect, clip: Rect) -> Option<Rect> {
    let x0 = bbox.left().max(clip.left());
    let y0 = bbox.top().max(clip.top());
    let x1 = bbox.right().min(clip.right());
    let y1 = bbox.bottom().min(clip.bottom());
    if x1 < x0 || y1 < y0 {
        return None;
    }
    if (bbox.width > 0.0 && x1 == x0) || (bbox.height > 0.0 && y1 == y0) {
        return None;
    }
    Some(Rect::new(x0, y0, x1 - x0, y1 - y0))
}

/// Lightweight graphics state for path extraction. The dash array is empty (no allocation)
/// for solid lines, so q/Q save/restore allocates only while a dash is active.
#[derive(Debug, Clone)]
pub(crate) struct PathGraphicsState {
    pub ctm: Matrix,
    pub stroke_color_rgb: (f32, f32, f32),
    pub fill_color_rgb: (f32, f32, f32),
    pub line_width: f32,
    pub stroke_alpha: f32,
    pub fill_alpha: f32,
    pub line_cap: u8,
    pub line_join: u8,
    /// `d` operand: on/off lengths in user space and phase; an empty array is solid.
    pub dash: (Vec<f32>, f32),
}

impl PathGraphicsState {
    pub fn new() -> Self {
        Self {
            ctm: Matrix::identity(),
            stroke_color_rgb: (0.0, 0.0, 0.0),
            fill_color_rgb: (0.0, 0.0, 0.0),
            line_width: 1.0,
            stroke_alpha: 1.0,
            fill_alpha: 1.0,
            line_cap: 0,
            line_join: 0,
            dash: (Vec::new(), 0.0),
        }
    }
}

/// Graphics state stack using [`PathGraphicsState`]; save/restore clones it, allocating only while a dash is set.
pub(crate) struct PathGraphicsStateStack {
    stack: Vec<PathGraphicsState>,
    /// Stack length below which `Q` does not pop: the frame of the Form XObject being drawn. ~keep
    floor: usize,
}

impl PathGraphicsStateStack {
    pub fn new() -> Self {
        Self {
            stack: vec![PathGraphicsState::new()],
            floor: 1,
        }
    }

    pub fn current(&self) -> &PathGraphicsState {
        self.stack.last().expect("Stack should never be empty")
    }

    pub fn current_mut(&mut self) -> &mut PathGraphicsState {
        self.stack.last_mut().expect("Stack should never be empty")
    }

    pub fn save(&mut self) {
        let state = self.current().clone();
        self.stack.push(state);
    }

    pub fn restore(&mut self) {
        if self.stack.len() > self.floor {
            self.stack.pop();
        }
    }

    /// Open the state frame of a Form XObject. A `Q` inside the Form cannot pop below it, and
    /// [`Self::leave_form`] drops whatever `q` the Form left unbalanced.
    pub(crate) fn enter_form(&mut self) -> (usize, usize) {
        let saved = (self.stack.len(), self.floor);
        self.save();
        self.floor = self.stack.len();
        saved
    }

    pub(crate) fn leave_form(&mut self, (depth, floor): (usize, usize)) {
        self.stack.truncate(depth.max(1));
        self.floor = floor;
    }
}

/// The dash pattern as drawn, in page space, or `None` when it paints a solid line: an empty array,
/// lengths that are negative or non-finite, a collapsed CTM scale, or gaps of zero length (§8.4.3.6).
fn visible_dash((array, phase): &(Vec<f32>, f32), scale: f32) -> Option<(Vec<f32>, f32)> {
    if array.is_empty() {
        return None;
    }
    let scaled: Vec<f32> = array.iter().map(|length| length * scale).collect();
    if scaled.iter().any(|length| !length.is_finite() || *length < 0.0) || !phase.is_finite() {
        return None;
    }
    // An odd-length array repeats with the roles swapped, so every length is a gap at some point. ~keep
    let gaps_are_open = if scaled.len() % 2 == 1 {
        scaled.iter().any(|length| *length > 0.0)
    } else {
        scaled.iter().skip(1).step_by(2).any(|gap| *gap > 0.0)
    };
    gaps_are_open.then(|| (scaled, phase * scale))
}

/// Fill rule for path filling operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FillRule {
    /// Non-zero winding number rule (f, F operators)
    NonZero,
    /// Even-odd rule (f* operator)
    EvenOdd,
}

/// The shared parser's result per `gs` name. Omitted fields stay `None` so each application
/// inherits them from the current state. ~keep
#[derive(Debug, Default)]
pub(crate) struct PathExtGStateCache {
    container: Option<std::sync::Arc<crate::object::Object>>,
    states: std::collections::HashMap<String, CachedPathExtGState>,
}

#[derive(Debug)]
struct CachedPathExtGState {
    parsed: crate::rendering::ext_gstate::ParsedExtGState,
    failures: Vec<crate::object::ObjectRef>,
    checked_epoch: usize,
}

#[derive(Debug, Default)]
struct PathReferenceFailures {
    epochs: std::collections::HashMap<crate::object::ObjectRef, usize>,
    current: Vec<crate::object::ObjectRef>,
}

impl PathReferenceFailures {
    fn record(&mut self, reference: crate::object::ObjectRef, epoch: usize) {
        self.epochs.insert(reference, epoch);
        self.current.push(reference);
    }
}

#[derive(Debug, PartialEq, Eq, Hash)]
struct FormPathKey {
    object: crate::object::ObjectRef,
    placement: [i32; 6],
    stroke: Option<[u32; 3]>,
    fill: Option<[u32; 3]>,
    stroke_alpha: u32,
    fill_alpha: u32,
    line_width: u32,
    line_cap: u8,
    line_join: u8,
    dash: Vec<u32>,
    dash_phase: u32,
    layer: Option<String>,
    clip_region: Option<Option<[u32; 4]>>,
}

/// Path extractor for accumulating path operations from content streams.
///
/// This struct maintains state during content stream processing and accumulates
/// path operations. When a painting operator is encountered, the current path
/// is finalized and added to the extracted paths list.
///
/// # XObject Support
///
/// The extractor can recursively process Form XObjects by maintaining a reference
/// to page resources and the document. When encountering a `Do` operator with a
/// Form XObject name, it will:
/// 1. Resolve the XObject from resources
/// 2. Check if it's a Form (not Image)
/// 3. Apply coordinate transformations
/// 4. Recursively extract paths from the XObject stream
///
/// XObjects are tracked to prevent infinite loops from circular references.
#[derive(Debug)]
pub struct PathExtractor {
    /// Accumulated complete paths
    paths: Vec<PathContent>,
    /// Paths painted so far, kept or not. Form repeats are judged by this count, so a read that keeps
    /// only filled paths skips the same repeats as a read that keeps them all. ~keep
    painted: usize,
    /// Whether a path painted without a visible fill is dropped instead of kept.
    fills_only: bool,
    /// Current path being constructed
    current_operations: Vec<PathOperation>,
    /// Current point (set by MoveTo, LineTo, CurveTo, etc.)
    current_point: Option<Point>,
    /// Start point of current subpath (for ClosePath)
    subpath_start: Option<Point>,
    /// Current graphics state snapshot (for colors, line style)
    current_stroke_color: Option<Color>,
    current_fill_color: Option<Color>,
    current_line_width: f32,
    current_stroke_alpha: f32,
    current_fill_alpha: f32,
    current_line_cap: LineCap,
    current_line_join: LineJoin,
    current_dash: (Vec<f32>, f32),
    /// Current transformation matrix for coordinate transformation
    ctm: Matrix,
    /// Active clipping region stack in page space (saved/restored by `q`/`Q`).
    clip_stack: Vec<ClipRegion>,
    /// Stack length below which `Q` must not pop: the frame of the Form XObject being drawn.
    clip_floor: usize,
    /// Clipping path bbox queued by `W`/`W*`, applied after the next painting operator (§8.5.4).
    pending_clip: Option<Rect>,
    /// Page resources for XObject resolution
    resources: Option<std::sync::Arc<crate::object::Object>>,
    /// Stack of XObjects being processed to detect cycles
    xobject_processing_stack: Vec<FormPathKey>,
    /// Last extracted path count after processing each Form. Repeating it without an intervening
    /// path is redundant; after intervening paint it may cover a different color. ~keep
    processed_xobjects: std::collections::HashMap<FormPathKey, usize>,
    /// Maximum XObject nesting depth (prevent stack overflow)
    max_xobject_depth: usize,
    /// Cached XObject name → ObjectRef mapping, built on first lookup.
    cached_xobject_dict: Option<std::collections::HashMap<String, crate::object::ObjectRef>>,
    extgstate_cache: PathExtGStateCache,
    /// Failed references are shared across resource scopes: aliases must not decode the same
    /// broken stream repeatedly. Only actual object publication makes them retryable. ~keep
    failed_path_references: std::sync::Mutex<PathReferenceFailures>,
    path_recovery_epoch: usize,
    /// Stack of active Optional Content Group (PDF "layer") names. Each
    /// `BDC`/`BMC` operator (any tag) pushes one entry and each `EMC` pops
    /// one, so the depth tracks the marked-content nesting precisely
    /// (ISO 32000-1:2008 §8.11, §14.6). Entries are stored *pre-resolved*
    /// to the effective layer at that level: an `/OC` tag whose property
    /// dict resolves to a named OCG stores that name, while non-`/OC`
    /// marked content (and `/OC` regions whose name did not resolve)
    /// inherits the layer already in effect. The top entry is therefore
    /// always the active layer, making `current_layer` O(1).
    oc_layer_stack: Vec<Option<String>>,
    /// Entries of `oc_layer_stack` below this belong to an enclosing content stream. ~keep
    oc_layer_floor: usize,
}

/// Resources, XObject name cache, and ExtGState caches of the scope a Form XObject replaced.
pub(crate) type SavedResourceScope = (
    Option<std::sync::Arc<crate::object::Object>>,
    Option<std::collections::HashMap<String, crate::object::ObjectRef>>,
    PathExtGStateCache,
);

impl PathExtractor {
    /// Create a new path extractor.
    pub fn new() -> Self {
        Self {
            paths: Vec::new(),
            painted: 0,
            fills_only: false,
            current_operations: Vec::new(),
            current_point: None,
            subpath_start: None,
            current_stroke_color: Some(Color::black()),
            current_fill_color: Some(Color::black()),
            current_line_width: 1.0,
            current_stroke_alpha: 1.0,
            current_fill_alpha: 1.0,
            current_line_cap: LineCap::Butt,
            current_line_join: LineJoin::Miter,
            current_dash: (Vec::new(), 0.0),
            ctm: Matrix::identity(),
            clip_stack: vec![ClipRegion::Unclipped],
            clip_floor: 1,
            pending_clip: None,
            resources: None,
            xobject_processing_stack: Vec::new(),
            processed_xobjects: std::collections::HashMap::new(),
            max_xobject_depth: crate::limits::ResourceLimits::default().max_form_depth as usize,
            cached_xobject_dict: None,
            extgstate_cache: PathExtGStateCache::default(),
            failed_path_references: std::sync::Mutex::default(),
            path_recovery_epoch: 0,
            oc_layer_stack: Vec::new(),
            oc_layer_floor: 0,
        }
    }

    /// Push an entry onto the marked-content layer stack.
    ///
    /// Pass `Some(name)` for `BDC /OC <<...>>` (or `BDC /OC /MC0`) where
    /// the property dict resolves to a named Optional Content Group. Pass
    /// `None` for any other `BDC`/`BMC` (e.g. `BDC /Span <<...>>`,
    /// `BDC /Artifact`) so the stack stays balanced and outer OCG context
    /// continues to apply to nested non-OC content.
    pub fn push_oc_layer(&mut self, layer: Option<String>) {
        // Store the *effective* layer for this nesting level: an `/OC` tag
        // with a resolved OCG name takes effect; every other entry (non-OC
        // `BDC`/`BMC`, or an `/OC` whose name did not resolve) inherits the
        // layer already in effect. Pre-resolving here keeps `current_layer`
        // O(1) instead of an O(depth) scan on every finalized path. ~keep
        let effective = layer.or_else(|| self.oc_layer_stack.last().cloned().flatten());
        self.oc_layer_stack.push(effective);
    }

    /// Pop the most recently pushed marked-content entry (called on `EMC`).
    /// No-op if the stack is empty — keeps extraction robust against PDFs
    /// with unbalanced markers.
    pub fn pop_oc_layer(&mut self) {
        if self.oc_layer_stack.len() > self.oc_layer_floor {
            self.oc_layer_stack.pop();
        }
    }

    /// Keep `EMC` from popping entries below `floor`; returns the previous floor.
    pub(crate) fn set_oc_layer_floor(&mut self, floor: usize) -> usize {
        std::mem::replace(&mut self.oc_layer_floor, floor)
    }

    /// Current marked-content nesting depth. Paired with [`truncate_oc_layers`]
    /// to isolate a Form XObject's marked-content scope from its caller.
    pub(crate) fn oc_layer_depth(&self) -> usize {
        self.oc_layer_stack.len()
    }

    /// Drop any marked-content entries pushed above `depth`. Called when a
    /// Form XObject content stream returns so an unbalanced `BDC` left open
    /// inside the XObject cannot leak its layer onto the caller's subsequent
    /// paths. The spec requires per-stream balance (§14.6), but real-world
    /// PDFs occasionally violate it.
    pub(crate) fn truncate_oc_layers(&mut self, depth: usize) {
        self.oc_layer_stack.truncate(depth);
    }

    /// Return the active Optional Content Group ("layer") name, or `None`
    /// if no `/OC` region is currently in effect. O(1): each stack entry is
    /// pre-resolved to its effective layer by [`push_oc_layer`].
    fn current_layer(&self) -> Option<String> {
        self.oc_layer_stack.last().cloned().flatten()
    }

    /// Set the page resources for XObject resolution.
    pub fn set_resources(&mut self, resources: crate::object::Object) {
        self.set_shared_resources(std::sync::Arc::new(resources));
    }

    /// Like [`Self::set_resources`] for a dictionary the document cache already holds.
    pub(crate) fn set_shared_resources(&mut self, resources: std::sync::Arc<crate::object::Object>) {
        self.resources = Some(resources);
        self.extgstate_cache = PathExtGStateCache::default();
        *self.failed_path_references.lock_or_recover() = PathReferenceFailures::default();
    }

    /// The resource dictionary currently in scope — the page resources, or
    /// the active Form XObject's own `/Resources` after a [`swap_resources`].
    /// Used to resolve `BDC /OC /Name` property references against the
    /// current `/Properties` subdictionary (ISO 32000-1:2008 §14.6.2).
    pub(crate) fn current_resources(&self) -> Option<&crate::object::Object> {
        self.resources.as_deref()
    }

    /// Swap in a new resource scope for `Do` name lookups and return the
    /// previous scope so the caller can restore it after descending into a
    /// nested Form XObject. The ExtGState caches belong to the scope, so they travel with
    /// it and the entered scope starts empty. Clears the name→ref
    /// cache so the next `resolve_xobject_ref` call rebuilds it against the
    /// new scope.
    ///
    /// Needed because Form XObjects that carry their own /Resources define a
    /// fresh XObject name scope — without swapping, nested `/Name Do`
    /// operators resolve against the parent scope and can trigger pathological
    /// cross-recursion between sibling forms whose local resource names happen
    /// to collide with parent form names.
    pub(crate) fn swap_resources(
        &mut self,
        new_resources: Option<std::sync::Arc<crate::object::Object>>,
    ) -> SavedResourceScope {
        let prev_resources = std::mem::replace(&mut self.resources, new_resources);
        let prev_cache = self.cached_xobject_dict.take();
        let prev_extgstates = std::mem::take(&mut self.extgstate_cache);
        (prev_resources, prev_cache, prev_extgstates)
    }

    /// Restore the scope previously returned by
    /// [`swap_resources`].
    pub(crate) fn restore_resources(&mut self, saved: SavedResourceScope) {
        self.resources = saved.0;
        self.cached_xobject_dict = saved.1;
        self.extgstate_cache = saved.2;
    }

    /// An epoch change permits a cheap availability check, not a retry: unrelated compressed
    /// resources must not reopen a broken stream or invalidate an unaffected partial patch. ~keep
    pub(crate) fn prepare_path_extgstates<F>(&mut self, name: &str, recovery_epoch: usize, mut available: F)
    where
        F: FnMut(crate::object::ObjectRef) -> bool,
    {
        self.path_recovery_epoch = recovery_epoch;
        self.failed_path_references.lock_or_recover().current.clear();
        let retry = self.extgstate_cache.states.get_mut(name).is_some_and(|cached| {
            if cached.failures.is_empty() || cached.checked_epoch == recovery_epoch {
                return false;
            }
            cached.checked_epoch = recovery_epoch;
            cached.failures.iter().any(|reference| available(*reference))
        });
        if retry {
            self.extgstate_cache.states.remove(name);
        }
    }

    pub(crate) fn load_path_object<F, G>(
        &self,
        reference: crate::object::ObjectRef,
        available: G,
        load: F,
    ) -> Option<std::sync::Arc<crate::object::Object>>
    where
        F: FnOnce(crate::object::ObjectRef) -> crate::error::Result<std::sync::Arc<crate::object::Object>>,
        G: FnOnce(crate::object::ObjectRef) -> bool,
    {
        {
            let mut failures = self.failed_path_references.lock_or_recover();
            if let Some(failed_epoch) = failures.epochs.get(&reference).copied() {
                if failed_epoch == self.path_recovery_epoch || !available(reference) {
                    failures.record(reference, self.path_recovery_epoch);
                    return None;
                }
                failures.epochs.remove(&reference);
            }
        }
        match load(reference) {
            Ok(object) if matches!(*object, crate::object::Object::Null) => {}
            Ok(object) => return Some(object),
            Err(error) => crate::error::trace_recovery("load_path_graphics_state", &error),
        }
        self.failed_path_references
            .lock_or_recover()
            .record(reference, self.path_recovery_epoch);
        None
    }

    /// Load the scope's indirect `/ExtGState` container on first use and keep it, so each
    /// `gs` name borrows it instead of re-cloning the whole dictionary.
    pub(crate) fn extgstate_container<F, G>(&mut self, available: G, load: F) -> Option<&crate::object::Object>
    where
        F: FnOnce(crate::object::ObjectRef) -> crate::error::Result<std::sync::Arc<crate::object::Object>>,
        G: FnOnce(crate::object::ObjectRef) -> bool,
    {
        if self.extgstate_cache.container.is_none() {
            let loaded = self
                .resources
                .as_ref()
                .and_then(|resources| resources.as_dict()?.get("ExtGState")?.as_reference())
                .and_then(|reference| self.load_path_object(reference, available, load));
            self.extgstate_cache.container = loaded;
        }
        self.loaded_extgstate_container()
    }

    /// The container cached by [`extgstate_container`], if it loaded.
    pub(crate) fn loaded_extgstate_container(&self) -> Option<&crate::object::Object> {
        self.extgstate_cache.container.as_deref()
    }

    pub(crate) fn cache_path_extgstate(&mut self, name: &str, parsed: crate::rendering::ext_gstate::ParsedExtGState) {
        let failures = self.failed_path_references.lock_or_recover().current.clone();
        self.extgstate_cache.states.insert(
            name.to_owned(),
            CachedPathExtGState {
                parsed,
                failures,
                checked_epoch: self.path_recovery_epoch,
            },
        );
    }

    pub(crate) fn apply_cached_path_extgstate(&mut self, name: &str, state: &mut PathGraphicsState) -> bool {
        let Some(cached) = self.extgstate_cache.states.get(name) else {
            return false;
        };
        let parsed = &cached.parsed;
        // The parser keeps CA as written; the path state keeps it inside 0..1. A NaN CA leaves the stroke
        // opacity unchanged, because NaN survives a clamp and would hide every later stroke. An infinite
        // value is clamped to 0 or 1, as is a finite CA beyond the f32 range, which parses to infinity. ~keep
        let alpha = parsed
            .stroke_alpha
            .filter(|alpha| !alpha.is_nan())
            .map(|alpha| alpha.clamp(0.0, 1.0));
        let fill_alpha = parsed.fill_alpha.filter(|alpha| !alpha.is_nan());
        if let Some((lengths, phase)) = &parsed.dash {
            state.dash.0.clone_from(lengths);
            state.dash.1 = *phase;
            self.current_dash.0.clone_from(lengths);
            self.current_dash.1 = *phase;
        }
        if let Some(alpha) = alpha {
            state.stroke_alpha = alpha;
            self.set_stroke_alpha(alpha);
        }
        if let Some(alpha) = fill_alpha {
            state.fill_alpha = alpha.clamp(0.0, 1.0);
            self.current_fill_alpha = state.fill_alpha;
        }
        true
    }

    /// Resolve an XObject name to its ObjectRef, caching the XObject dict on first call.
    pub(crate) fn resolve_xobject_ref<F>(&mut self, name: &str, mut load_object: F) -> Option<crate::object::ObjectRef>
    where
        F: FnMut(crate::object::ObjectRef) -> crate::error::Result<std::sync::Arc<crate::object::Object>>,
    {
        if self.cached_xobject_dict.is_none() {
            let mut map = std::collections::HashMap::new();

            let resources = self.resources.as_ref()?;
            let resolved_resources = if let Some(ref_obj) = resources.as_reference() {
                load_object(ref_obj).ok()?
            } else {
                std::sync::Arc::clone(resources)
            };
            let resources_dict = resolved_resources.as_dict()?;
            let xobject_obj = resources_dict.get("XObject")?;
            let resolved_xobject_obj = if let Some(ref_obj) = xobject_obj.as_reference() {
                load_object(ref_obj).ok()?
            } else {
                std::sync::Arc::new(xobject_obj.clone())
            };
            if let Some(xobject_dict) = resolved_xobject_obj.as_dict() {
                for (key, val) in xobject_dict.iter() {
                    if let Some(obj_ref) = val.as_reference() {
                        map.insert(key.clone(), obj_ref);
                    }
                }
            }
            self.cached_xobject_dict = Some(map);
        }

        self.cached_xobject_dict.as_ref()?.get(name).copied()
    }

    /// Compute a rounded fingerprint of the current CTM for dedup purposes.
    /// Translation components (e, f) are rounded to 0.1 while scale/rotation
    /// components (a-d) are rounded to 0.01, balancing dedup accuracy with
    /// floating-point tolerance. Uses banker's-style `f32::round` so negative
    /// values round symmetrically rather than truncating toward zero.
    fn ctm_fingerprint(ctm: &Matrix) -> [i32; 6] {
        [
            (ctm.a * 100.0).round() as i32,
            (ctm.b * 100.0).round() as i32,
            (ctm.c * 100.0).round() as i32,
            (ctm.d * 100.0).round() as i32,
            (ctm.e * 10.0).round() as i32,
            (ctm.f * 10.0).round() as i32,
        ]
    }

    fn form_path_key(&self, object: crate::object::ObjectRef) -> FormPathKey {
        let color_bits = |color: Color| [color.r.to_bits(), color.g.to_bits(), color.b.to_bits()];
        FormPathKey {
            object,
            placement: Self::ctm_fingerprint(&self.ctm),
            stroke: self.current_stroke_color.map(color_bits),
            fill: self.current_fill_color.map(color_bits),
            stroke_alpha: self.current_stroke_alpha.to_bits(),
            fill_alpha: self.current_fill_alpha.to_bits(),
            line_width: self.current_line_width.to_bits(),
            line_cap: self.current_line_cap as u8,
            line_join: self.current_line_join as u8,
            dash: self.current_dash.0.iter().map(|length| length.to_bits()).collect(),
            dash_phase: self.current_dash.1.to_bits(),
            layer: self.current_layer(),
            clip_region: self.active_clip().key_bits(),
        }
    }

    /// Replace the number of Forms read inside one another.
    pub(crate) fn set_max_form_depth(&mut self, depth: u32) {
        self.max_xobject_depth = depth as usize;
    }

    pub(crate) fn can_process_xobject(&self, xobject_ref: crate::object::ObjectRef) -> bool {
        self.xobject_processing_stack.len() < self.max_xobject_depth
            && !self
                .xobject_processing_stack
                .iter()
                .any(|key| key.object == xobject_ref)
            && self.processed_xobjects.get(&self.form_path_key(xobject_ref)) != Some(&self.painted)
    }

    /// Keep only the paths painted with a visible fill; every other painted path is dropped.
    pub(crate) fn keep_fills_only(&mut self) {
        self.fills_only = true;
    }

    /// Push an XObject and its inherited paint state before entering the Form.
    pub(crate) fn push_xobject(&mut self, xobject_ref: crate::object::ObjectRef) {
        self.xobject_processing_stack.push(self.form_path_key(xobject_ref));
    }

    /// Remember where this Form last painted in the extracted sequence.
    pub(crate) fn pop_xobject(&mut self) {
        if let Some(key) = self.xobject_processing_stack.pop() {
            self.processed_xobjects.insert(key, self.painted);
        }
    }

    /// Pop an XObject from the processing stack after a failure.
    /// Does NOT mark it as permanently processed, allowing retry.
    pub(crate) fn pop_xobject_failed(&mut self) {
        self.xobject_processing_stack.pop();
    }

    /// Update the current transformation matrix.
    pub fn set_ctm(&mut self, ctm: Matrix) {
        self.ctm = ctm;
    }

    /// Update graphics state from a GraphicsState snapshot.
    pub fn update_from_state(&mut self, state: &GraphicsState) {
        self.ctm = state.ctm;
        self.current_line_width = state.line_width;
        self.current_stroke_alpha = state.stroke_alpha;
        self.current_fill_alpha = state.fill_alpha;

        // Convert line cap (0=butt, 1=round, 2=square) ~keep
        self.current_line_cap = match state.line_cap {
            1 => LineCap::Round,
            2 => LineCap::Square,
            _ => LineCap::Butt,
        };

        // Convert line join (0=miter, 1=round, 2=bevel) ~keep
        self.current_line_join = match state.line_join {
            1 => LineJoin::Round,
            2 => LineJoin::Bevel,
            _ => LineJoin::Miter,
        };

        let (r, g, b) = state.stroke_color_rgb;
        self.current_stroke_color = Some(Color::new(r, g, b));

        let (r, g, b) = state.fill_color_rgb;
        self.current_fill_color = Some(Color::new(r, g, b));
        self.current_dash = state.dash_pattern.clone();
    }

    /// Update extractor state from a lightweight path graphics state.
    pub(crate) fn update_from_path_state(&mut self, state: &PathGraphicsState) {
        self.ctm = state.ctm;
        self.current_line_width = state.line_width;
        self.current_stroke_alpha = state.stroke_alpha;
        self.current_fill_alpha = state.fill_alpha;
        self.current_line_cap = match state.line_cap {
            1 => LineCap::Round,
            2 => LineCap::Square,
            _ => LineCap::Butt,
        };
        self.current_line_join = match state.line_join {
            1 => LineJoin::Round,
            2 => LineJoin::Bevel,
            _ => LineJoin::Miter,
        };
        let (r, g, b) = state.stroke_color_rgb;
        self.current_stroke_color = Some(Color::new(r, g, b));
        let (r, g, b) = state.fill_color_rgb;
        self.current_fill_color = Some(Color::new(r, g, b));
        self.current_dash = state.dash.clone();
    }

    fn active_clip(&self) -> ClipRegion {
        *self.clip_stack.last().expect("clip stack is never empty")
    }

    pub(crate) fn save_clip(&mut self) {
        self.clip_stack.push(self.active_clip());
    }

    pub(crate) fn restore_clip(&mut self) {
        if self.clip_stack.len() > self.clip_floor {
            self.clip_stack.pop();
        }
        self.pending_clip = None;
    }

    /// Open the clip frame of a Form XObject. A `Q` inside the Form cannot pop below it, and
    /// [`Self::leave_form_clip`] drops whatever `q` the Form left unbalanced.
    pub(crate) fn enter_form_clip(&mut self) -> (usize, usize) {
        let saved = (self.clip_stack.len(), self.clip_floor);
        self.save_clip();
        self.clip_floor = self.clip_stack.len();
        saved
    }

    pub(crate) fn leave_form_clip(&mut self, (depth, floor): (usize, usize)) {
        self.clip_stack.truncate(depth.max(1));
        self.clip_floor = floor;
        self.pending_clip = None;
    }

    fn commit_pending_clip(&mut self) {
        if let Some(clip_rect) = self.pending_clip.take() {
            let next = self.active_clip().intersect_with(clip_rect);
            if let Some(slot) = self.clip_stack.last_mut() {
                *slot = next;
            }
        }
    }

    /// Set the line dash pattern (`d` operator); an empty array restores a solid line.
    pub fn set_dash(&mut self, array: Vec<f32>, phase: f32) {
        self.current_dash = (array, phase);
    }

    pub(crate) fn set_stroke_alpha(&mut self, alpha: f32) {
        self.current_stroke_alpha = alpha;
    }

    /// Set stroke color.
    pub fn set_stroke_color(&mut self, color: Color) {
        self.current_stroke_color = Some(color);
    }

    /// Set fill color.
    pub fn set_fill_color(&mut self, color: Color) {
        self.current_fill_color = Some(color);
    }

    /// Set line width.
    pub fn set_line_width(&mut self, width: f32) {
        self.current_line_width = width;
    }

    /// Set line cap style.
    pub fn set_line_cap(&mut self, cap: LineCap) {
        self.current_line_cap = cap;
    }

    /// Set line join style.
    pub fn set_line_join(&mut self, join: LineJoin) {
        self.current_line_join = join;
    }

    /// Move to a point (m operator).
    ///
    /// Begins a new subpath at the specified point.
    pub fn move_to(&mut self, x: f32, y: f32) {
        let point = self.transform_point(x, y);
        self.current_operations.push(PathOperation::MoveTo(point.x, point.y));
        self.current_point = Some(point);
        self.subpath_start = Some(point);
    }

    /// Line to a point (l operator).
    ///
    /// Adds a line segment from the current point to the specified point.
    pub fn line_to(&mut self, x: f32, y: f32) {
        let point = self.transform_point(x, y);
        self.current_operations.push(PathOperation::LineTo(point.x, point.y));
        self.current_point = Some(point);
    }

    /// Cubic Bezier curve (c operator).
    ///
    /// Adds a cubic Bezier curve from the current point to (x3, y3),
    /// using (x1, y1) and (x2, y2) as control points.
    pub fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x3: f32, y3: f32) {
        let p1 = self.transform_point(x1, y1);
        let p2 = self.transform_point(x2, y2);
        let p3 = self.transform_point(x3, y3);
        self.current_operations
            .push(PathOperation::CurveTo(p1.x, p1.y, p2.x, p2.y, p3.x, p3.y));
        self.current_point = Some(p3);
    }

    /// Cubic Bezier curve with first control point = current point (v operator).
    ///
    /// Adds a cubic Bezier curve from the current point to (x3, y3),
    /// using the current point as the first control point and (x2, y2) as the second.
    pub fn curve_to_v(&mut self, x2: f32, y2: f32, x3: f32, y3: f32) {
        let p1 = self.current_point.unwrap_or(Point::new(0.0, 0.0));
        let p2 = self.transform_point(x2, y2);
        let p3 = self.transform_point(x3, y3);
        self.current_operations
            .push(PathOperation::CurveTo(p1.x, p1.y, p2.x, p2.y, p3.x, p3.y));
        self.current_point = Some(p3);
    }

    /// Cubic Bezier curve with second control point = end point (y operator).
    ///
    /// Adds a cubic Bezier curve from the current point to (x3, y3),
    /// using (x1, y1) as the first control point and (x3, y3) as the second.
    pub fn curve_to_y(&mut self, x1: f32, y1: f32, x3: f32, y3: f32) {
        let p1 = self.transform_point(x1, y1);
        let p3 = self.transform_point(x3, y3);
        self.current_operations
            .push(PathOperation::CurveTo(p1.x, p1.y, p3.x, p3.y, p3.x, p3.y));
        self.current_point = Some(p3);
    }

    /// A `re` whose operands are missing or not numbers. The full read takes it for a rectangle of no area, as
    /// earlier releases did; the bounded fills read adds no subpath, so a clip on it hides nothing. ~keep
    pub fn rectangle_without_operands(&mut self) {
        if !self.fills_only {
            self.rectangle(0.0, 0.0, 0.0, 0.0);
        }
    }

    /// Rectangle (re operator).
    ///
    /// Adds a complete rectangle subpath.
    pub fn rectangle(&mut self, x: f32, y: f32, width: f32, height: f32) {
        let p1 = self.transform_point(x, y);
        let p2 = self.transform_point(x + width, y);
        let p3 = self.transform_point(x + width, y + height);
        let p4 = self.transform_point(x, y + height);
        if p1.y == p2.y && p2.x == p3.x && p3.y == p4.y && p4.x == p1.x {
            self.current_operations
                .push(PathOperation::Rectangle(p1.x, p1.y, p3.x - p1.x, p3.y - p1.y));
        } else {
            // ~keep A skewed or rotated rectangle is a polygon. Preserve its winding and start point.
            self.current_operations.extend([
                PathOperation::MoveTo(p1.x, p1.y),
                PathOperation::LineTo(p2.x, p2.y),
                PathOperation::LineTo(p3.x, p3.y),
                PathOperation::LineTo(p4.x, p4.y),
                PathOperation::ClosePath,
            ]);
        }

        // Rectangle implicitly closes the subpath ~keep
        self.current_point = Some(p1);
        self.subpath_start = Some(p1);
    }

    /// Close the current subpath (h operator).
    ///
    /// Adds a line segment from the current point to the start of the subpath.
    pub fn close_path(&mut self) {
        self.current_operations.push(PathOperation::ClosePath);
        if let Some(start) = self.subpath_start {
            self.current_point = Some(start);
        }
    }

    /// Stroke the path (S operator).
    pub fn stroke(&mut self) {
        self.finalize_path(true, false, FillRule::NonZero);
    }

    /// Close and stroke the path (s operator).
    pub fn close_and_stroke(&mut self) {
        self.close_path();
        self.stroke();
    }

    /// Fill the path (f or F operator).
    pub fn fill(&mut self, rule: FillRule) {
        self.finalize_path(false, true, rule);
    }

    /// Fill and stroke the path (B operator).
    pub fn fill_and_stroke(&mut self, rule: FillRule) {
        self.finalize_path(true, true, rule);
    }

    /// Close, fill and stroke the path (b operator).
    pub fn close_fill_and_stroke(&mut self, rule: FillRule) {
        self.close_path();
        self.fill_and_stroke(rule);
    }

    /// End path without painting (n operator).
    ///
    /// Used primarily with clipping paths.
    pub fn end_path(&mut self) {
        self.commit_pending_clip();
        self.current_operations.clear();
        self.current_point = None;
        self.subpath_start = None;
    }

    /// Set clipping path using non-zero winding rule (W operator).
    ///
    /// The clip is not content. A read that tracks clips cuts the page clip to the bounding box of the path
    /// when the path ends.
    pub fn clip_non_zero(&mut self) {
        self.apply_clip();
    }

    /// Set clipping path using even-odd rule (W* operator).
    pub fn clip_even_odd(&mut self) {
        self.apply_clip();
    }

    fn apply_clip(&mut self) {
        if self.current_operations.is_empty() {
            return;
        }
        // ISO 32000 §8.5.4: W/W* takes effect after the next path-painting operator. ~keep
        self.pending_clip = Some(path_operations_bbox(&self.current_operations));
    }

    /// Transform a point using the current CTM.
    fn transform_point(&self, x: f32, y: f32) -> Point {
        self.ctm.transform_point(x, y)
    }

    /// Finalize the current path and add it to the extracted paths.
    fn finalize_path(&mut self, stroke: bool, fill: bool, _rule: FillRule) {
        if self.current_operations.is_empty() {
            self.commit_pending_clip();
            return;
        }
        self.painted += 1;
        if self.fills_only && !(fill && self.current_fill_alpha > 0.0 && self.current_fill_color.is_some()) {
            self.end_path();
            return;
        }

        let active_clip = self.active_clip();
        if active_clip == ClipRegion::Empty {
            self.end_path();
            return;
        }

        let raw_bbox = path_operations_bbox(&self.current_operations);
        let mut path = PathContent::new(raw_bbox);
        path.operations = std::mem::take(&mut self.current_operations);

        if stroke && self.current_stroke_alpha > 0.0 {
            path.stroke_color = self.current_stroke_color;
            // The `w` operand is in user space while the path coordinates
            // above were CTM-transformed (§8.4.3.2: the line width is
            // transformed like all other geometry). Store the effective
            // rendered width — `sqrt(|det|)` is the standard uniform-scale
            // approximation renderers use — so `stroke_width` and `bbox`
            // share one coordinate space. ~keep
            path.stroke_width = self.current_line_width * self.ctm.stroke_scale();
            path.line_cap = self.current_line_cap;
            path.line_join = self.current_line_join;
            // Dash lengths are user-space like `w`, so they scale with the CTM the same way. ~keep
            path.dash_pattern = visible_dash(&self.current_dash, self.ctm.stroke_scale());
        } else {
            path.stroke_color = None;
        }

        if fill && self.current_fill_alpha > 0.0 {
            path.fill_color = self.current_fill_color;
        } else {
            path.fill_color = None;
        }

        if let ClipRegion::Rect(clip) = active_clip {
            // Fall back to `rendered_bbox()` only when a stroke's centerline misses `clip`
            // but its stroke width reaches into it, preserving the visible clipped strip. ~keep
            let clipped = clip_bbox(raw_bbox, clip).or_else(|| {
                if !path.has_stroke() {
                    return None;
                }
                clip_bbox(path.rendered_bbox(), clip).or_else(|| clip_bbox(miter_reach_bbox(&path), clip))
            });
            let Some(bbox) = clipped else {
                self.end_path();
                return;
            };
            path.bbox = bbox;
        }

        // Attach the active Optional Content Group (PDF "layer") name, if
        // the path was emitted inside a `BDC /OC … EMC` region. ~keep
        path.layer = self.current_layer();

        self.paths.push(path);
        self.commit_pending_clip();

        self.current_point = None;
        self.subpath_start = None;
    }

    /// Finish extraction and return all extracted paths.
    pub fn finish(mut self) -> Vec<PathContent> {
        self.paths.shrink_to_fit();
        self.paths
    }

    /// Get the number of paths extracted so far.
    pub fn path_count(&self) -> usize {
        self.paths.len()
    }

    /// Check if there's a path currently being constructed.
    pub fn has_current_path(&self) -> bool {
        !self.current_operations.is_empty()
    }
}

impl Default for PathExtractor {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
