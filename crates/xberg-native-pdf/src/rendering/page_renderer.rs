//! Page renderer using tiny-skia.
//!
//! This module implements the core PDF rendering logic, converting
//! PDF operators into tiny-skia drawing commands.
#![allow(
    clippy::manual_div_ceil,
    clippy::field_reassign_with_default,
    clippy::collapsible_if,
    clippy::needless_borrow,
    clippy::get_first,
    clippy::if_same_then_else,
    clippy::needless_return_with_question_mark,
    clippy::ptr_arg
)]

use crate::content::graphics_state::{GraphicsState, GraphicsStateStack, Matrix};
use crate::content::operators::Operator;
use crate::content::parser::parse_content_stream_for;
use crate::document::PdfDocument;
use crate::error::{Error, Result};
use crate::limits::ResourceLimits;
use crate::object::{Object, ObjectRef};
use crate::rendering::ext_gstate::{ExtGStateFont, ParsedExtGState, parse_ext_g_state_inner};
use crate::rendering::path_rasterizer::PathRasterizer;
use crate::rendering::resolution::{
    DeviceColor, IccTransformCache, LogicalColor, PaintIntent, PaintKind, PaintSide, ResolutionContext,
    ResolutionPipeline, ResolvedColor,
};
use crate::rendering::sidecar::{self as sidecar_mod, CmykSidecar, page_declares_transparency_or_overprint};
use crate::rendering::text_rasterizer::TextRasterizer;
use crate::rendering::{device_bounds_rasterizable, guarded_fill_path, guarded_mask_fill_path, guarded_stroke_path};

use crate::fonts::FontInfo;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tiny_skia::{Color, PathBuilder, Pixmap, PixmapPaint, Transform};

#[path = "color_operators.rs"]
mod color_operators;
#[path = "path_operators.rs"]
mod path_operators;
const COLOR_OPERATOR_TRACE_TARGET: &str = module_path!();

#[path = "image_budget.rs"]
mod image_budget;
#[path = "knockout.rs"]
mod knockout;
#[path = "knockout_resources.rs"]
mod knockout_resources;
#[path = "page_renderer_ops_color.rs"]
mod page_renderer_ops_color;
#[path = "page_renderer_ops_paint.rs"]
mod page_renderer_ops_paint;
#[path = "page_renderer_ops_scope.rs"]
mod page_renderer_ops_scope;
#[path = "page_renderer_ops_state.rs"]
mod page_renderer_ops_state;
#[path = "page_renderer_ops_text.rs"]
mod page_renderer_ops_text;
#[path = "page_renderer_ops_xobject.rs"]
mod page_renderer_ops_xobject;
use page_renderer_ops_state::{OpEnv, OpLoopState};
#[path = "page_renderer_image_mask_ccitt.rs"]
mod page_renderer_image_mask_ccitt;
#[path = "page_renderer_images.rs"]
mod page_renderer_images;
#[path = "page_renderer_overprint.rs"]
mod page_renderer_overprint;
#[path = "page_renderer_setup.rs"]
mod page_renderer_setup;
#[path = "page_renderer_type3.rs"]
mod page_renderer_type3;
use knockout::{KnockoutGroup, KnockoutShape, PatternShape};
#[path = "group_compositing.rs"]
mod group_compositing;
use group_compositing::{FormInvocation, GroupReplay, GroupSidecar};
#[path = "group_process_text.rs"]
mod group_process_text;
use super::text_rasterizer::TextRun;
use group_process_text::GroupTextPaint;
#[path = "opaque_blit.rs"]
mod opaque_blit;
#[path = "raster_budget.rs"]
mod raster_budget;
#[path = "region_snapshot.rs"]
mod region_snapshot;
pub(super) use raster_budget::PngRenderBudget;
#[cfg(test)]
use raster_budget::png_working_bytes_fit;
pub(super) use raster_budget::straight_rgb8_in_place;
#[cfg(test)]
pub(super) use raster_budget::{PNG_FIXED_OVERHEAD, RGBA_AND_PNG_BYTES_PER_PIXEL};
use raster_budget::{declares_spot_soft_mask, encode_png, fit_png_dpi, raster_dimensions, resize_rgba};
use region_snapshot::{
    PixelRect, RegionSnapshot, RgbaSnapshot, SpotMirror, clip_paint_bounds, form_paint_bounds, image_paint_bounds,
    path_paint_bounds,
};

/// Which path-paint side(s) [`PageRenderer::pipeline_resolve_paint_gs`]
/// should resolve for the current operator.
///
/// Text operators (`Tj` / `TJ` / `'` / `"`) use the sibling
/// [`PageRenderer::pipeline_resolve_text_colors`] instead — it returns
/// `Option<ResolvedColors>` rather than `Option<GraphicsState>` so the
/// text rasteriser's internal `current_gs` clone (the one that advances
/// `text_matrix` per glyph or per `TJ` element) is the only
/// `GraphicsState` allocation on the text path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PipelinePaintKind {
    /// `f`, `F`, `f*` — path-fill only.
    PathFill,
    /// `S` — path-stroke only.
    PathStroke,
    /// `B`, `b`, `B*`, `b*` — fill then stroke (one spliced clone covers
    /// both passes; the fill pass reads `fill_*` fields, the stroke pass
    /// reads `stroke_*` fields).
    PathFillStroke,
    /// `Do` with `/Subtype /Image` and `/ImageMask true` — stencil mask
    /// painted with the current fill colour. Behaviourally identical to
    /// [`PipelinePaintKind::PathFill`] inside the helper (one fill-side
    /// resolve, splice into `fill_color_rgb` / `fill_alpha`), but kept as
    /// a distinct variant so the call site reads as "image-mask intent"
    /// rather than "secretly a path fill" — and so a future wave that
    /// needs image-mask-specific routing (e.g. per-pixel overprint
    /// against an image mask painted with a spot colour) can branch on
    /// this without changing the path-fill arms.
    ImageMask,
}

/// Resolved RGBA colours destined for the text rasteriser, side by side.
///
/// The operator arm picks the colours from
/// [`PageRenderer::pipeline_resolve_text_colors`] and hands them to
/// `render_text` / `render_tj_array`. The rasteriser already clones the
/// `GraphicsState` to advance `text_matrix` per glyph or per `TJ`
/// element, so it splices the overrides into that clone — no
/// operator-arm-side allocation happens on the text path.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ResolvedColors {
    /// Fill RGBA, populated when `gs.render_mode` selects the fill side
    /// (Tr ∈ {0, 2, 4, 6}) and the pipeline produced an RGBA result.
    pub(crate) fill: Option<(f32, f32, f32, f32)>,
    /// Stroke RGBA, populated when `gs.render_mode` selects the stroke
    /// side (Tr ∈ {1, 2, 5, 6}) and the pipeline produced an RGBA
    /// result.
    pub(crate) stroke: Option<(f32, f32, f32, f32)>,
}

impl ResolvedColors {
    /// `true` when neither side carries an override.
    pub(crate) fn is_empty(&self) -> bool {
        self.fill.is_none() && self.stroke.is_none()
    }
}

/// Image output formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    /// Portable Network Graphics
    Png,
    /// Joint Photographic Experts Group
    Jpeg,
    /// Raw premultiplied RGBA8888 pixels, row-major, top-left origin.
    /// `data.len() == width * height * 4`. No encoding overhead; callers
    /// that need straight (un-premultiplied) alpha must convert themselves.
    RawRgba8,
}

/// Where the renderer looks for a face when a font has no embedded program.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FontSource {
    /// The installed system fonts, then the faces bundled with this crate.
    #[default]
    SystemThenBundled,
    /// Only the faces bundled with this crate; the installed fonts are never read.
    BundledOnly,
}

/// Options for page rendering.
#[derive(Debug, Clone)]
pub struct RenderOptions {
    /// Resolution in dots per inch (default: 150)
    pub dpi: u32,
    /// Output image format (default: PNG)
    pub format: ImageFormat,
    /// Background color (RGBA, default: white)
    pub background: Option<[f32; 4]>,
    /// Whether to render annotations (default: true)
    pub render_annotations: bool,
    /// JPEG quality (1-100, default: 85)
    pub jpeg_quality: u8,
    /// Optional Content Group (layer) names to exclude from rendering.
    ///
    /// When a BDC operator with tag "OC" references an OCG whose /Name matches
    /// one of these entries, all graphical content within that marked content
    /// scope is suppressed (not painted). Empty means render everything.
    pub excluded_layers: HashSet<String>,
    /// Explicit float scale factor set by `render_page_fit`.
    /// When `Some`, bypasses integer-DPI quantization so fit dimensions are
    /// exact. Not part of the public API; set via `render_page_fit` only.
    pub(crate) scale_override: Option<f32>,
    /// Render the page's `/CropBox` (clipped to the `/MediaBox`) instead of the whole `/MediaBox`
    /// (default: false).
    pub honor_crop_box: bool,
    /// Where faces for non-embedded fonts come from (default: [`FontSource::SystemThenBundled`]).
    pub font_source: FontSource,
}

impl Default for RenderOptions {
    fn default() -> Self {
        Self {
            dpi: 150,
            format: ImageFormat::Png,
            background: Some([1.0, 1.0, 1.0, 1.0]),
            render_annotations: true,
            jpeg_quality: 85,
            excluded_layers: HashSet::new(),
            scale_override: None,
            honor_crop_box: false,
            font_source: FontSource::default(),
        }
    }
}

impl RenderOptions {
    /// Set a transparent background (no background fill).
    pub fn with_transparent_background(mut self) -> Self {
        self.background = None;
        self
    }
}

impl RenderOptions {
    /// Create options with specified DPI.
    pub fn with_dpi(dpi: u32) -> Self {
        Self {
            dpi,
            ..Default::default()
        }
    }

    /// Set format to JPEG with quality (clamped to 1-100).
    pub fn as_jpeg(mut self, quality: u8) -> Self {
        self.format = ImageFormat::Jpeg;
        self.jpeg_quality = quality.clamp(1, 100);
        self
    }

    /// Set format to raw premultiplied RGBA8888 (no encoding overhead).
    pub fn as_raw(mut self) -> Self {
        self.format = ImageFormat::RawRgba8;
        self
    }
}

/// A rendered page image.
pub struct RenderedImage {
    /// Raw image data
    pub data: Vec<u8>,
    /// Width in pixels
    pub width: u32,
    /// Height in pixels
    pub height: u32,
    /// Format of the image data
    pub format: ImageFormat,
    /// Warnings and errors raised while this page was drawn, such as a dropped glyph or a
    /// skipped image. An attempt that was refused and redone at a lower resolution adds none, so a
    /// warning it raised while loading something the document then cached, such as a font, is
    /// only in the `tracing` output.
    pub diagnostics: Vec<crate::diagnostics::RenderDiagnostic>,
}

impl RenderedImage {
    /// Save the image to a file.
    pub fn save(&self, path: impl AsRef<std::path::Path>) -> Result<()> {
        std::fs::write(path, &self.data).map_err(|e| Error::InvalidPdf(format!("Failed to write image: {}", e)))
    }

    /// Get the image data as bytes.
    pub fn as_bytes(&self) -> &[u8] {
        &self.data
    }
}

/// Page renderer that converts PDF pages to raster images.
pub struct PageRenderer {
    options: RenderOptions,
    pub(super) canvas_limits: Option<(u32, u64)>,
    source_image_budget: Option<image_budget::ImageBudget>,
    masked_widened_bytes: u64,
    pub(super) masked_fallback_draws: u32,
    pub(super) reported_source_budget_exceeded: bool,
    /// Leave a page JPEG that exceeds the source image budget unpainted rather than refusing the page.
    pub(super) omit_over_budget_images: bool,
    pub(super) text_contrast_probe: Option<super::text_contrast_probe::TextContrastProbe>,
    path_rasterizer: PathRasterizer,
    text_rasterizer: TextRasterizer,
    /// Draw text in the invisible rendering modes (3, or 7 where it clips) so the raster shows
    /// everything on the page except glyph ink.
    text_ink_suppressed: bool,
    suppressed_text_font: Option<String>,
    /// Leave every image XObject, image mask and inline image unpainted.
    images_suppressed: bool,
    image_selection: Option<(ObjectRef, bool)>,
    image_selection_matches: usize,
    /// Font cache (name -> FontInfo) for current context
    fonts: HashMap<String, Arc<FontInfo>>,
    /// The font reference of each key of `fonts` that an ExtGState `/Font` registered.
    ext_g_state_fonts: HashMap<String, (Arc<FontInfo>, Object)>,
    /// Color space cache (name -> Object) for current context
    color_spaces: HashMap<String, Object>,
    /// Snapshot of `options.excluded_layers` wrapped in an `Arc` so that every
    /// recursive `execute_operators` call holds a cheap reference instead of
    /// deep-cloning the set per nested Form XObject. Recomputed on the first
    /// access per `render_page` invocation. Stays `None` (no allocation) when
    /// the set is empty — the common case.
    excluded_layers_snapshot: Option<Arc<crate::optional_content::ExcludedLayers>>,
    /// Per-page compiled qcms transform cache. The resolution
    /// pipeline borrows this through `ResolutionContext` so every
    /// CMYK paint operator within a page reuses the same compiled
    /// `Transform` for a given `(profile, intent)` pair. Cleared per
    /// page in `render_page_with_options`; lives across paint
    /// operators within the page.
    pub(crate) icc_transform_cache: IccTransformCache,
    /// Depth counter for the SMask materialisation path. Incremented
    /// on entry to [`Self::apply_smask_after_paint`] and decremented
    /// on exit. When the counter reaches [`MAX_SMASK_DEPTH`] further
    /// SMask materialisation is skipped (the paint is left
    /// unmodulated) so adversarial cyclic `/G` references do not
    /// drive unbounded recursion. ISO 32000-1:2008 does not mandate a
    /// numeric cap; 32 levels is well above any realistic nesting and
    /// keeps the stack usage bounded.
    smask_depth: u32,
    /// Mask plane of the soft mask applied last on this page. Every paint under one soft mask
    /// otherwise re-renders the mask form into a full-page pixmap. Only filled when no work
    /// budget tracks the page, and cleared at every page start.
    smask_alpha_cache: Option<SmaskAlphaCache>,
    /// Set once a workspace refusal forces a lower-DPI retry, so the retry does not spend limit
    /// on the cache again. Cleared at every page start.
    smask_cache_refused: bool,
    /// Soft-mask forms being rendered, outermost first. A mask's image is never omitted for the budget:
    /// leaving it out would change what the mask paints rather than only drop a picture.
    soft_mask_depth: usize,
    /// Per-page CMYK + spot-ink compositing sidecar. When present,
    /// every opaque CMYK paint mirrors its plate values into the
    /// CMYK lanes so the compose-first and overprint-correction
    /// paths read the backdrop CMYK quadruple directly instead of
    /// inverting the post-ICC RGB (lossy under non-linear OutputIntent
    /// profiles). The CMYK lane layout matches the RGBA pixmap:
    /// 4 bytes per pixel (C, M, Y, K), row-major, width × height —
    /// preserved byte-for-byte from the round-4 shape.
    ///
    /// The sidecar additionally carries one tint plane per discovered
    /// spot ink, sized at page setup from the page's resource tree
    /// (ISO 32000-1:2008 §8.6.6.4 / §8.6.6.5 declarations on
    /// `/Resources/ColorSpace` and nested Form XObjects). The spot
    /// lanes sit ALONGSIDE the CMYK blend space per §11.7.3 — they
    /// are NOT a blend space themselves, since §11.3.4 and §11.6.6
    /// (Table 147) forbid `Separation` and `DeviceN` as blend spaces.
    ///
    /// Lazy allocation: stays `None` for pages without an OutputIntent
    /// CMYK profile and pages whose resources declare no transparency
    /// or overprint trigger. The detection-OFF path is byte-identical
    /// to the pre-sidecar behaviour because the consuming helpers
    /// fall back to additive-clamp inversion when the sidecar is
    /// `None`.
    cmyk_sidecar: Option<CmykSidecar>,
    /// When `true`, allocate the CMYK + spot sidecar on every
    /// transparency-detected page regardless of whether the document
    /// declares a CMYK `OutputIntent`. The separation-renderer's
    /// composite-then-decompose entry point flips this so the spot
    /// lanes and the process plane survive the render even for press
    /// jobs whose `OutputIntent` is missing or non-CMYK. The detection
    /// gate ([`page_declares_transparency_or_overprint`]) is still
    /// honoured; detection-OFF pages never allocate a sidecar.
    pub(crate) force_cmyk_sidecar: bool,
    /// Latch on the H3b silent-K=0 warning: when the document declares
    /// `/OutputIntents` but no usable CMYK profile parses out, the
    /// RGB→CMYK fallback emits K=0 (losing the K plane). The first
    /// fallback hit logs once; subsequent paints stay silent so the
    /// log doesn't spam on a degenerate document. Reset on each
    /// `render_page_with_options` entry.
    k_zero_warning_emitted: bool,
    /// Recursion depth for Type 3 glyph rendering. A Type 3 glyph's
    /// CharProcs stream is executed re-entrantly through
    /// [`Self::execute_operators`]; a glyph that (directly or via a Form
    /// XObject) shows text in the same Type 3 font would otherwise recurse
    /// without bound. Incremented on entry to [`Self::render_type3_glyph`]
    /// and decremented on exit; glyphs at or beyond [`MAX_TYPE3_DEPTH`] are
    /// skipped (their advance width is still applied by the caller).
    type3_depth: u32,
    /// Glyph procedures the current page may still run, from [`MAX_TYPE3_GLYPHS_PER_PAGE`].
    type3_glyphs_left: u32,
    /// Whether the page has already reported a glyph refused for [`MAX_TYPE3_GLYPHS_PER_PAGE`].
    type3_limit_reported: bool,
    /// Per glyph procedure entered under a clip: the caller's mask and the one installed on the entry.
    #[cfg(test)]
    type3_clip_shares: Vec<(Arc<tiny_skia::Mask>, Arc<tiny_skia::Mask>)>,
    form_depth: u32,
    /// State a form XObject's operator run starts from; consumed by the next run.
    pub(super) form_entry: Option<FormEntry>,
    pattern_depth: u32,
    /// Cell pixels the current page's tiling patterns have rasterised and blitted so far.
    tiling_work: u64,
    /// [`MAX_TILING_WORK`], lowered by tests.
    tiling_work_limit: u64,
    tiling_over_budget_reported: bool,
    /// Active Type 3 `d1` fill-colour lock. When `Some`, a `d1` glyph
    /// description is being executed: the glyph is a stencil painted with
    /// this fill colour and every colour-setting operator inside it is
    /// ignored (ISO 32000-1:2008 §9.6.5.2). `None` for `d0` glyphs and all
    /// ordinary content, which paint with their own colour operators.
    type3_fill_lock: Option<(f32, f32, f32)>,
    knockout_shape: Option<KnockoutShape>,
    knockout_resources: knockout_resources::KnockoutResources,
    #[cfg(test)]
    paint_operator_calls: usize,
    #[cfg(test)]
    rgba_snapshot_bytes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    sidecar_snapshot_bytes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    group_alpha_snapshot_bytes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    group_canvas_bytes: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    smask_form_renders: usize,
    /// Take whole-page group snapshots, the control the narrowed ones are compared against.
    #[cfg(test)]
    full_group_snapshots: bool,
}

/// Everything that decides the mask plane of a soft mask: the form, how it is projected and
/// the device frame it is rendered into.
#[derive(Clone, PartialEq)]
struct SmaskAlphaKey {
    form_ref: crate::object::ObjectRef,
    subtype: crate::content::graphics_state::SoftMaskSubtype,
    backdrop: Option<Vec<f32>>,
    transfer: Option<Object>,
    transform: Transform,
    width: u32,
    height: u32,
    depth: u32,
    /// The form nesting limit cuts a mask's drawing short, so the same mask drawn at another form
    /// depth can come out differently.
    form_depth: u32,
}

/// Per-pixel mask values for a key; `None` is a luminosity group that painted nothing, whose
/// mask is discarded.
struct SmaskAlphaCache {
    key: SmaskAlphaKey,
    /// `Discarded` for a luminosity group that painted nothing; `Plane` when the plane is kept
    /// by `knockout_resources`, which may evict it to satisfy a reservation.
    kind: SmaskAlphaKind,
}

#[derive(Clone, Copy)]
enum SmaskAlphaKind {
    Discarded,
    Plane,
}

/// Maximum SMask materialisation recursion depth. A cyclic
/// `/SMask /G` chain (form XObject whose own ExtGState declares the
/// same `/SMask`) would otherwise drive unbounded recursion. The cap
/// is chosen above any realistic nesting depth so legitimate PDFs are
/// unaffected; adversarial inputs fall through to the no-soft-mask
/// branch once the cap engages.
pub(crate) const MAX_SMASK_DEPTH: u32 = 32;

/// Maximum Type 3 glyph rendering recursion depth. A Type 3 CharProcs
/// stream is executed re-entrantly, so a glyph that shows text in the same
/// Type 3 font (directly or through a nested Form XObject) would recurse
/// without bound. The cap sits well above any realistic nesting; glyphs at
/// or beyond it are skipped while their advance width is still applied.
pub(crate) const MAX_TYPE3_DEPTH: u32 = 8;

/// Type 3 glyph procedures one page may run. The depth cap does not bound a glyph that shows its own
/// font several times, which multiplies at every level.
pub(crate) const MAX_TYPE3_GLYPHS_PER_PAGE: u32 = 50_000;

/// Maximum tiling-pattern nesting depth: a `/PatternType 1` content stream may
/// set the very pattern it is painting.
pub(crate) const MAX_PATTERN_DEPTH: u32 = 8;

/// Work one page render may spend on tiling patterns, in pixels: each cell raster (with a floor,
/// plus its stream length), and each tile times the part of the cell that can reach the page. Fills
/// past it are flooded.
pub(crate) const MAX_TILING_WORK: u64 = 1024 * 1024 * 1024;

/// Outcome of resolving a generic (non-device-family) colour space for the
/// plain fill-colour operator (`Operator::SetFillColor`, i.e. `sc`).
/// `HandledNoChange` distinguishes "the space was recognised but leaves
/// `fill_color_rgb` untouched" (`/Separation` / `/DeviceN`, whose colour the
/// paint-time pipeline resolves) from `Unhandled`, for which the caller
/// still applies the `components[0]`-as-gray fallback. ~keep
enum FillColorSpaceResolution {
    Rgb(f32, f32, f32),
    HandledNoChange,
    Unhandled,
}

/// Outcome of resolving a generic (non-device-family) colour space for the
/// pattern-capable `scn`/`SCN` operators (`SetFillColorN` / `SetStrokeColorN`).
/// `RgbCmyk` additionally carries the CMYK quadruple that
/// `/DeviceN /Process`-attributed paints must populate on the graphics state
/// for the §11.7.4.3 overprint blend (see the call sites). ~keep
enum ScnColorSpaceResolution {
    Rgb(f32, f32, f32),
    RgbCmyk((f32, f32, f32), (f32, f32, f32, f32)),
    HandledNoChange,
    Unhandled,
}

/// Graphics state and clip a form XObject's operator run starts from.
#[derive(Clone)]
pub(super) struct FormEntry {
    pub(super) gs: Option<GraphicsState>,
    pub(super) clip: Option<Arc<tiny_skia::Mask>>,
}

/// Read-only paint context threaded through the post-paint colour-lane
/// modulator helpers (`PageRenderer::apply_paint_modulators` /
/// `apply_sidecar_paint_modulators`). Bundles the parameters shared by every
/// modulator call site into one struct instead of passing them positionally
/// at each of the ten call sites. ~keep
struct PaintModulatorContext<'a> {
    gs: &'a GraphicsState,
    doc: &'a PdfDocument,
    page_num: usize,
    resources: &'a Object,
    base_transform: Transform,
    fill_side: bool,
    knockout_coverage: Option<&'a [u8]>,
}

/// Pre-paint snapshots consumed by `PageRenderer::apply_paint_modulators`.
/// This is the cadence shared by the combo path ops (`B`/`b`/`B*`/`b*`),
/// text-showing (`Tj`/`'`/`"`/`TJ`), `Do`, and `sh`. ~keep
struct GroupPathSnapshot {
    alpha: RegionSnapshot<1>,
    source: [f32; 4],
    _workspace: knockout_resources::Reservation,
}

struct PaintModulatorSnapshots {
    process_path: Option<GroupPathSnapshot>,
    cmyk_compose: Option<RgbaSnapshot>,
    overprint: Option<RgbaSnapshot>,
    spot: Option<SpotMirror>,
    smask: Option<PaintMaskSnapshots>,
}

/// Pre-paint snapshots consumed by
/// `PageRenderer::apply_sidecar_paint_modulators`. This is the cadence
/// shared by the plain stroke (`S`) and fill (`f`/`F`) path ops. Unlike
/// `PaintModulatorSnapshots`, it additionally mirrors the CMYK and RGB
/// sidecar planes and always runs the coverage-driven spot
/// mirror. ~keep
struct SidecarPaintModulatorSnapshots {
    cmyk_compose: Option<RgbaSnapshot>,
    overprint: Option<RgbaSnapshot>,
    cmyk_sidecar: Option<RgbaSnapshot>,
    rgb_sidecar: Option<RgbaSnapshot>,
    smask: Option<PaintMaskSnapshots>,
}

struct PaintMaskSnapshots {
    rgba: RgbaSnapshot,
    spots: Option<RegionSnapshot<1>>,
    process: Option<RgbaSnapshot>,
    shape: Option<KnockoutShape>,
    _workspace: Option<knockout_resources::Reservation>,
}

/// Blend each plane stacked in `dest` against its pre-paint `snapshot`, weighted per pixel by
/// `mask_alpha`.
///
/// Outside the snapshot the paint left the pixel as it was, and `m * p + (1 - m) * p` rounds back
/// to `p` for a finite `m`, so only the snapshot's pixels and non-finite mask values (a NaN blend
/// stores 0) can change it.
fn blend_region<const CHANNELS: usize>(dest: &mut [u8], snapshot: &RegionSnapshot<CHANNELS>, mask_alpha: &[f32]) {
    let pixel_count = mask_alpha.len();
    let blend = |painted: u8, backed: u8, m: f32| {
        (m * f32::from(painted) + (1.0 - m) * f32::from(backed))
            .clamp(0.0, 255.0)
            .round() as u8
    };
    if mask_alpha.iter().any(|m| !m.is_finite()) {
        for (pixel, bytes) in dest.as_chunks_mut::<CHANNELS>().0.iter_mut().enumerate() {
            let m = mask_alpha[pixel % pixel_count];
            if !m.is_finite() && !snapshot.holds(pixel) {
                for byte in bytes {
                    *byte = blend(*byte, *byte, m);
                }
            }
        }
    }
    for (first, backed_row) in snapshot.rows() {
        for (offset, backed) in backed_row.as_chunks::<CHANNELS>().0.iter().enumerate() {
            let pixel = first + offset;
            let m = mask_alpha[pixel % pixel_count];
            for (painted, &backed) in dest[pixel * CHANNELS..(pixel + 1) * CHANNELS].iter_mut().zip(backed) {
                *painted = blend(*painted, backed, m);
            }
        }
    }
}

/// Colour resolved from an `/ICCBased` colour-space array's stream `/N`
/// component count (ISO 32000-1 §8.6.5.5: N=1 DeviceGray-like, N=3
/// DeviceRGB-like, N=4 DeviceCMYK-like). Returns `None` when the stream
/// can't be resolved, isn't a dictionary, `/N` doesn't match one of the
/// three cases, or `components` is too short for that case — matching the
/// original inline `match n { .. _ => {} }` no-op. Shared by all four
/// `sc`/`SC`/`scn`/`SCN` colour-space resolvers below. ~keep
fn resolve_iccbased_stream_color(
    doc: &PdfDocument,
    iccbased_stream_ref: &Object,
    components: &[f32],
) -> Option<(f32, f32, f32)> {
    let dict_obj = doc.resolve_object(iccbased_stream_ref).ok()?;
    let dict = dict_obj.as_dict()?;
    let n = dict.get("N").and_then(|o| o.as_integer()).unwrap_or(3);
    match n {
        1 if !components.is_empty() => Some((components[0], components[0], components[0])),
        3 if components.len() >= 3 => Some((components[0], components[1], components[2])),
        4 if components.len() >= 4 => Some(cmyk_to_rgb(components[0], components[1], components[2], components[3])),
        _ => None,
    }
}

/// Generic (non-device-family) colour-space resolution for the plain `sc`
/// fill-colour operator (`Operator::SetFillColor`). ~keep
fn resolve_generic_fill_color(
    resolved_space: Option<&Object>,
    doc: &PdfDocument,
    components: &[f32],
    icc_cache: Option<&IccTransformCache>,
) -> FillColorSpaceResolution {
    let Some(rs) = resolved_space else {
        return FillColorSpaceResolution::Unhandled;
    };
    let Some(arr) = rs.as_array() else {
        return FillColorSpaceResolution::Unhandled;
    };
    let Some(type_name) = arr.first().and_then(|o| o.as_name()) else {
        return FillColorSpaceResolution::Unhandled;
    };
    match type_name {
        "ICCBased" if arr.len() > 1 => match resolve_iccbased_stream_color(doc, &arr[1], components) {
            Some((r, g, b)) => FillColorSpaceResolution::Rgb(r, g, b),
            None => FillColorSpaceResolution::Unhandled,
        },
        "Separation" | "DeviceN" => FillColorSpaceResolution::HandledNoChange,
        "Indexed" if !components.is_empty() => {
            let spaces = HashMap::new();
            let ctx = ResolutionContext::new(doc, &spaces).with_icc_transform_cache(icc_cache);
            let logical = LogicalColor::Spaced {
                space: rs,
                components: smallvec::SmallVec::from_slice(components),
            };
            match crate::rendering::resolution::color::ColorResolver::new().resolve(&logical, &ctx, 1.0) {
                Ok(ResolvedColor::Rgba { r, g, b, .. }) => FillColorSpaceResolution::Rgb(r, g, b),
                Ok(ResolvedColor::Cmyk { c, m, y, k, .. }) => {
                    let (r, g, b) = cmyk_to_rgb(c, m, y, k);
                    FillColorSpaceResolution::Rgb(r, g, b)
                }
                _ => FillColorSpaceResolution::Unhandled,
            }
        }
        _ => FillColorSpaceResolution::Unhandled,
    }
}

/// Generic (non-device-family) colour-space resolution for the plain `SC`
/// stroke-colour operator (`Operator::SetStrokeColor`). Unlike the fill-side
/// resolver above, the original inline match here only ever recognised
/// `/ICCBased` — `/Separation`, `/DeviceN` and `/Indexed` fall through to
/// the caller's gray fallback, matching the asymmetry already present in
/// the pre-extraction code. ~keep
fn resolve_generic_stroke_color(
    resolved_space: Option<&Object>,
    doc: &PdfDocument,
    components: &[f32],
) -> Option<(f32, f32, f32)> {
    let rs = resolved_space?;
    let arr = rs.as_array()?;
    let type_name = arr.first().and_then(|o| o.as_name())?;
    if type_name != "ICCBased" || arr.len() <= 1 {
        return None;
    }
    resolve_iccbased_stream_color(doc, &arr[1], components)
}

impl PageRenderer {
    /// The graphics state a visible text show paints with. A render without glyph ink draws
    /// text in the invisible modes of ISO 32000-1 §9.3.6, which still advance the text matrix:
    /// mode 3 for fill and stroke, mode 7 where the glyphs also clip. A clip silhouette is drawn
    /// through `coverage_only_gs`, which sets mode 0, so it keeps its glyph paint.
    fn text_paint_state<'a>(&self, gs: &'a GraphicsState) -> std::borrow::Cow<'a, GraphicsState> {
        if !self.text_ink_suppressed
            && self
                .suppressed_text_font
                .as_deref()
                .is_none_or(|font| gs.font_name.as_deref() != Some(font))
        {
            return std::borrow::Cow::Borrowed(gs);
        }
        let mut invisible = gs.clone();
        invisible.render_mode = if gs.render_mode >= 4 { 7 } else { 3 };
        std::borrow::Cow::Owned(invisible)
    }

    /// Page images the last render left unpainted for exceeding the source image budget.
    pub(super) fn omitted_images(&self) -> u32 {
        self.source_image_budget
            .as_ref()
            .map_or(0, image_budget::ImageBudget::omitted)
    }

    pub(super) fn type0_ink_loss(&self) -> bool {
        self.text_rasterizer.type0_ink_loss()
    }

    pub(super) fn render_page_with_budget(
        &mut self,
        page_num: usize,
        doc: &PdfDocument,
        png_budget: Option<PngRenderBudget>,
    ) -> Result<(RenderedImage, u32)> {
        let _warnings = doc.warning_scope();
        let _page = crate::extractors::warnings::page_scope(page_num);
        self.smask_cache_refused = false;
        let (result, diagnostics) = crate::diagnostics::collect(|| {
            // The document caches these reads, so a retry would not raise their warnings again and
            // those of a refused attempt are discarded. An error is left to the attempt. ~keep
            let _ = doc.get_page_resources_shared(page_num);
            let _ = doc.get_page_content_shared(page_num);
            self.render_page_with_workspace_retries(page_num, doc, png_budget, raster_budget::MAX_WORKSPACE_DPI_RETRIES)
        });
        let result = result.map(|(image, dpi)| (RenderedImage { diagnostics, ..image }, dpi));
        self.smask_alpha_cache = None;
        self.knockout_resources.release_plane();
        result
    }

    fn render_page_with_workspace_retries(
        &mut self,
        page_num: usize,
        doc: &PdfDocument,
        png_budget: Option<PngRenderBudget>,
        mut retries_left: usize,
    ) -> Result<(RenderedImage, u32)> {
        let mut dpi = self.options.dpi;
        let minimum = png_budget
            .as_ref()
            .map_or(dpi, |budget| budget.minimum_dpi.max(1).min(dpi));
        let can_resize = self.options.scale_override.is_none();
        self.knockout_resources
            .reset(png_budget.as_ref().map(|budget| budget.max_working_bytes));

        loop {
            // A refused attempt draws nothing that is returned, so its diagnostics go with it. ~keep
            let (result, diagnostics) =
                crate::diagnostics::attempt(|| self.render_page_at_dpi(page_num, doc, png_budget.as_ref(), &mut dpi));
            let Some((required, limit)) = self.knockout_resources.workspace_shortfall() else {
                diagnostics.keep();
                return result;
            };
            if result.is_ok() || !can_resize || dpi <= minimum {
                diagnostics.keep();
                return result;
            }
            self.cmyk_sidecar = None;
            self.smask_cache_refused = true;
            self.knockout_resources.reset_attempt();
            // ~keep Each refused reservation may expose a later peak. When measured retries
            // run out, try the floor once without resetting the page's paint count.
            if retries_left == 0 {
                dpi = minimum;
                return self.render_page_at_dpi(page_num, doc, png_budget.as_ref(), &mut dpi);
            }
            retries_left -= 1;
            dpi = raster_budget::dpi_after_workspace_refusal(dpi, minimum, required, limit);
        }
    }

    fn render_page_at_dpi(
        &mut self,
        page_num: usize,
        doc: &PdfDocument,
        png_budget: Option<&PngRenderBudget>,
        admitted_dpi: &mut u32,
    ) -> Result<(RenderedImage, u32)> {
        self.knockout_shape = None;
        self.type3_glyphs_left = MAX_TYPE3_GLYPHS_PER_PAGE;
        self.type3_limit_reported = false;
        self.tiling_work = 0;
        self.tiling_over_budget_reported = false;
        self.reported_source_budget_exceeded = false;
        self.masked_widened_bytes = 0;
        self.masked_fallback_draws = 0;
        self.source_image_budget = png_budget.map(|budget| {
            if self.omit_over_budget_images {
                image_budget::ImageBudget::omitting_over_budget(budget.max_working_bytes)
            } else {
                image_budget::ImageBudget::new(budget.max_working_bytes)
            }
        });
        self.fonts.clear();
        self.ext_g_state_fonts.clear();
        self.color_spaces.clear();
        // The renderer's qcms cache is per-page, so reusing the renderer on
        // another document cannot hit a stale reference. Behind it the
        // document's bounded cache keeps profiles and transforms across
        // pages. ~keep
        self.icc_transform_cache.clear();
        self.icc_transform_cache
            .attach_document(std::sync::Arc::clone(&doc.icc_cache));
        self.smask_alpha_cache = None;
        // Reset the H3b silent-K=0 warning latch so a new page's first
        // RGB-to-CMYK fallback under a declared-but-unparseable
        // /OutputIntents profile logs once on the new page (instead
        // of staying suppressed across all subsequent renders on this
        // long-lived PageRenderer). ~keep
        self.k_zero_warning_emitted = false;
        // Same page scope for the glyph-drop warning latch: a new page warns
        // again per broken font, so bulk ingestion never goes silent. ~keep
        self.text_rasterizer.reset_page_warnings();

        // Refresh the excluded-layers snapshot once per page. The effective
        // set combines (a) the PDF's default-off OCGs per /OCProperties/D
        // (BaseState, /ON, /OFF) — ISO 32000-1 §8.11.4 — with (b) the caller's
        // explicit excluded_layers. This makes the renderer respect the PDF's
        // default visibility configuration, matching a viewer's initial state. ~keep
        let mut effective = crate::optional_content::compute_default_off_layers(doc);
        for name in &self.options.excluded_layers {
            effective.insert_name(name.clone());
        }
        self.excluded_layers_snapshot = if effective.is_empty() {
            None
        } else {
            Some(Arc::new(effective))
        };

        let page_info = doc.get_page_info(page_num)?;
        let media_box = super::page_render_box(
            &page_info.media_box,
            page_info.crop_box.as_ref().filter(|_| self.options.honor_crop_box),
        );

        // Calculate output dimensions, accounting for page rotation
        // `%` is a remainder and preserves sign, so a legal negative /Rotate (e.g. -90,
        // equivalent to 270 per ISO 32000-1 s7.7.3.3 Table 30) matched neither 90 nor
        // 270 below and the page rendered unrotated. rem_euclid normalizes to 0..359,
        // matching get_page_rotation's own `((raw % 360) + 360) % 360` convention. ~keep
        let rotation = page_info.rotation;
        let (page_w, page_h) = super::rotated_page_extent(&media_box, rotation);
        let scale_override = self.options.scale_override;
        let scale_at_dpi = |dpi| scale_override.unwrap_or(dpi as f32 / 72.0);
        let dimensions_at_dpi = |dpi| raster_dimensions(page_w, page_h, scale_at_dpi(dpi), scale_override.is_some());

        let mut dpi = *admitted_dpi;
        let admitted_png = png_budget
            .map(|budget| {
                let resources = doc.get_page_resources_shared(page_num)?;
                let spots = self.page_sidecar_spots(doc, page_num, &resources);
                // Top-level mask snapshots can be outside a reservation scope. Keep their
                // preflight allowance for ink pages. Group and paint workspace is checked
                // by the live reservations before allocation, including during source replay.
                let soft_mask =
                    spots.as_deref().is_some_and(|inks| !inks.is_empty()) && declares_spot_soft_mask(doc, &resources);
                dpi = fit_png_dpi(dpi, budget, spots.as_deref(), soft_mask, dimensions_at_dpi)?;
                Ok::<_, Error>((resources, spots))
            })
            .transpose()?;
        *admitted_dpi = dpi;
        let scale = scale_at_dpi(dpi);
        let (width, height) = dimensions_at_dpi(dpi);
        let canvas_limits = self.canvas_limits.unwrap_or_else(|| doc.limits().canvas());
        crate::limits::check_canvas(width, height, canvas_limits)?;
        doc.limits().check_interrupt()?;

        let mut pixmap =
            Pixmap::new(width, height).ok_or_else(|| Error::InvalidPdf("Failed to create pixmap".to_string()))?;

        if let Some(bg) = self.options.background {
            let [r, g, b, a] = bg;
            pixmap.fill(Color::from_rgba(r, g, b, a).unwrap_or(Color::WHITE));
        }

        // Create base transform: PDF coordinates to pixel coordinates
        // PDF origin is bottom-left; we flip Y and apply page rotation.
        // Per PDF spec §8.3.2.3, /Rotate specifies clockwise rotation.
        // The approach: first map PDF coords to an unrotated pixel space,
        // then rotate the entire result. ~keep
        let transform = super::page_base_transform(&media_box, rotation, scale);

        let (resources, admitted_spots) = match admitted_png {
            Some((resources, spots)) => (resources, Some(spots)),
            None => (doc.get_page_resources_shared(page_num)?, None),
        };
        self.load_resources(doc, &resources)?;

        self.cmyk_sidecar = None;
        let spots = admitted_spots.unwrap_or_else(|| self.page_sidecar_spots(doc, page_num, &resources));
        self.cmyk_sidecar = spots.map(|names| CmykSidecar::new(width, height, names));
        let retained_sidecar = self
            .cmyk_sidecar
            .as_ref()
            .map_or(0, |sidecar| sidecar.cmyk().len() + sidecar.spot_state().len());
        self.knockout_resources.canvas(pixmap.data().len() + retained_sidecar);

        let content_data = doc.get_page_content_shared(page_num)?;

        let operators = match parse_content_stream_for(&content_data, doc.limits()) {
            Ok(ops) => ops,
            Err(e) => {
                return Err(e);
            }
        };

        self.image_selection_matches = 0;
        let knockout = knockout::page_is_knockout(doc, page_num);
        if knockout {
            self.execute_knockout_group(&mut pixmap, transform, &operators, doc, page_num, &resources, Some(0))?;
        } else {
            self.execute_operators(&mut pixmap, transform, &operators, doc, page_num, &resources)?;
        }
        self.check_source_image_budget()?;

        if self.image_selection.is_some() && self.image_selection_matches != 1 {
            return Err(Error::Unsupported(
                "image selection requires exactly one page placement".into(),
            ));
        }
        if self.options.render_annotations {
            // Annotation resources can reuse the selected page image. Paint appearances without
            // the page-content selector in both composited views. ~keep
            let selection = self.image_selection.take();
            let annotations = self.render_annotations(&mut pixmap, transform, doc, page_num);
            self.image_selection = selection;
            annotations?;
        }
        self.check_source_image_budget()?;
        // Recovery along the way may have skipped content that was only cancelled. ~keep
        doc.limits().check_interrupt()?;

        if self.masked_fallback_draws > 0 {
            crate::diagnostics::diag_warn!(
                "{} masked image draws on page {} kept a coarser mask: the widened rasters of the page reached \
                 {MAX_MASKED_IMAGE_BYTES} bytes",
                self.masked_fallback_draws,
                page_num + 1
            );
        }

        let data = match self.options.format {
            ImageFormat::Png => encode_png(&pixmap)?,
            ImageFormat::Jpeg => self.encode_jpeg(&pixmap)?,
            ImageFormat::RawRgba8 => pixmap.take(),
        };

        Ok((
            RenderedImage {
                data,
                width,
                height,
                format: self.options.format,
                diagnostics: Vec::new(),
            },
            dpi,
        ))
    }

    fn page_sidecar_spots(&self, doc: &PdfDocument, page_num: usize, resources: &Object) -> Option<Vec<String>> {
        // Decide whether to allocate the CMYK + spot-ink sidecar. The
        // CMYK plane costs `4·width·height` bytes per page and mirrors
        // every opaque CMYK paint so the compose-first and overprint
        // correction helpers can read the backdrop CMYK quadruple
        // directly instead of inverting the post-ICC RGB. Each spot
        // ink adds one extra plane of `width·height` bytes.
        //
        // Allocation is gated on (a) the OutputIntent declares a
        // CMYK profile — without one, the process-side helpers would
        // not fire at all — and (b) the page resources declare
        // ExtGState entries that could drive transparency or
        // overprint, or the page's Form XObjects declare /Group dicts
        // or /SMask entries (which trigger transparency-group
        // compositing). When either condition is false the sidecar
        // stays `None` and the per-paint mirror is a no-op; the
        // detection-OFF path is byte-identical to the pre-sidecar
        // behaviour.
        //
        // The spot ink set is discovered with the same walker the
        // separation renderer's per-plate path uses (§8.6.6.4 /
        // §8.6.6.5: `/Separation` and non-process `/DeviceN`
        // colorants, with `/All` and `/None` filtered out). Sizing
        // the sidecar's spot lanes up front means subsequent paint
        // operators can blind-index by ink without re-walking the
        // resource tree. ~keep
        // ISO 32000-1 §11.7.3 + §11.7.4.2 + §10.5: the sidecar carries
        // the composite-then-separate workflow's process + spot lanes.
        // The default page-renderer path gates on the OutputIntent CMYK
        // profile because the compose-first / overprint-correction
        // helpers only fire when there is a non-trivial CMYK→RGB
        // transform to compose under. The separation entry point flips
        // `force_cmyk_sidecar` so the sidecar lives on every
        // detection-ON page regardless of OutputIntent — the per-plate
        // output is meaningful even without a press ICC profile (it is
        // the raw subtractive tint at every pixel). ~keep
        let needed = (self.force_cmyk_sidecar || doc.output_intent_cmyk_profile().is_some())
            && page_declares_transparency_or_overprint(doc, resources);
        needed.then(|| sidecar_mod::discover_page_spot_inks(doc, page_num))
    }

    /// Load resources (fonts, color spaces) into local cache.
    fn load_resources(&mut self, doc: &PdfDocument, resources: &Object) -> Result<()> {
        // A form's /Resources is often an indirect object; without resolving it the form's fonts are never
        // loaded and its text is drawn without font metrics. ~keep
        // A direct dictionary is read in place; only a reference is loaded. ~keep
        let loaded = resources.as_reference().and_then(|reference| {
            doc.load_object_shared(reference)
                .inspect_err(|error| {
                    crate::diagnostics::diag_warn!(
                        target: crate::LOG_TARGET_ROOT,
                        operation = "load_render_resources",
                        object_number = reference.id,
                        error_code = error.telemetry_code(),
                        error_offset = ?error.telemetry_offset(),
                        "rendering without the resources of an unreadable object"
                    );
                })
                .ok()
        });
        let resources = loaded.as_deref().unwrap_or(resources);
        if let Object::Dictionary(res_dict) = resources {
            tracing::debug!("Loading resources, keys: {:?}", res_dict.keys());
            if let Some(font_obj) = res_dict.get("Font") {
                tracing::debug!("Found Font resource");
                let font_dict_obj = doc.resolve_borrowed(font_obj)?;
                if let Some(font_dict) = font_dict_obj.as_dict() {
                    for (name, f_obj) in font_dict {
                        match doc.get_or_load_font_for_rendering(f_obj) {
                            Ok(info) => {
                                tracing::debug!(
                                    "Resolved font '{}': subtype={}, encoding={:?}, has_to_unicode={}, has_embedded={}",
                                    info.base_font,
                                    info.subtype,
                                    info.encoding,
                                    info.to_unicode.is_some(),
                                    info.embedded_font_data.is_some()
                                );
                                self.fonts.insert(name.clone(), info);
                            }
                            Err(error) => {
                                crate::diagnostics::diag_warn!(
                                    target: crate::LOG_TARGET_ROOT,
                                    operation = "load_render_font",
                                    error_code = error.telemetry_code(),
                                    error_offset = ?error.telemetry_offset(),
                                    "rendering text with fallback font data"
                                );
                            }
                        }
                    }
                }
            }

            if let Some(cs_obj) = res_dict.get("ColorSpace") {
                tracing::debug!("Found ColorSpace resource");
                let cs_dict_obj = doc.resolve_borrowed(cs_obj)?;
                if let Some(cs_dict) = cs_dict_obj.as_dict() {
                    for (name, o) in cs_dict {
                        if let Ok(resolved_cs) = doc.resolve_object(o) {
                            tracing::debug!("Resolved color space '{}': {:?}", name, resolved_cs);
                            self.color_spaces.insert(name.clone(), resolved_cs);
                        }
                    }
                }
            }

            // Borrowed, not resolved: a form without /Resources reloads the page's, once per paint. ~keep
            if let Some(xobj_obj) = res_dict.get("XObject") {
                let shared = xobj_obj.as_reference().map(|r| doc.load_object_shared(r)).transpose()?;
                if let Some(xobj_dict) = shared.as_deref().unwrap_or(xobj_obj).as_dict() {
                    tracing::debug!("XObject dict keys: {:?}", xobj_dict.keys());
                }
            }
        }
        Ok(())
    }

    /// Generic (non-device-family) colour-space resolution shared by the
    /// pattern-capable `scn`/`SCN` operators (`SetFillColorN` /
    /// `SetStrokeColorN`). The two call sites are identical apart from which
    /// `GraphicsState` fields they write, so the resolution logic lives here
    /// once. ~keep
    fn resolve_scn_color(
        &self,
        resolved_space: Option<&Object>,
        doc: &PdfDocument,
        components: &[f32],
        rendering_intent: &str,
    ) -> ScnColorSpaceResolution {
        let Some(rs) = resolved_space else {
            return ScnColorSpaceResolution::Unhandled;
        };
        let Some(arr) = rs.as_array() else {
            return ScnColorSpaceResolution::Unhandled;
        };
        let Some(type_name) = arr.first().and_then(|o| o.as_name()) else {
            return ScnColorSpaceResolution::Unhandled;
        };
        match type_name {
            "ICCBased" if arr.len() > 1 => match resolve_iccbased_stream_color(doc, &arr[1], components) {
                Some((r, g, b)) => ScnColorSpaceResolution::Rgb(r, g, b),
                None => ScnColorSpaceResolution::Unhandled,
            },
            "Separation" | "DeviceN" => {
                // §11.7.4.3 CompatibleOverprint reads `gs.fill_color_cmyk` /
                // `gs.stroke_color_cmyk` (when populated) to recover the
                // source CMYK for the `B(c_b, c_s)` blend function. A
                // `/DeviceN` paint that declares `/Process` attribution
                // (§8.6.6.5) carries process colorants directly in its
                // source tints, so that identity must be recovered here. ~keep
                if type_name == "DeviceN" {
                    let intent = crate::color::RenderingIntent::from_pdf_name(rendering_intent);
                    if let Some(cmyk) = crate::rendering::sidecar::extract_process_paint_cmyk(
                        rs,
                        components,
                        doc,
                        intent,
                        Some(&self.icc_transform_cache),
                    ) {
                        let rgb = cmyk_to_rgb(cmyk.0, cmyk.1, cmyk.2, cmyk.3);
                        return ScnColorSpaceResolution::RgbCmyk(rgb, cmyk);
                    }
                }
                ScnColorSpaceResolution::HandledNoChange
            }
            "Indexed" => ScnColorSpaceResolution::HandledNoChange,
            // Uncoloured tiling pattern (PaintType 2): the operands before the
            // pattern name are components of the underlying space, arr[1]
            // (ISO 32000-1 8.7.3.3). ~keep
            "Pattern" if arr.len() > 1 => {
                let base = doc.resolve_object(&arr[1]).unwrap_or_else(|_| arr[1].clone());
                match components_to_rgb_in_space(&base, components, doc)
                    .or_else(|| self.colorant_space_rgb(&base, components, doc))
                {
                    Some((r, g, b)) => ScnColorSpaceResolution::Rgb(r, g, b),
                    None => ScnColorSpaceResolution::Unhandled,
                }
            }
            _ => ScnColorSpaceResolution::Unhandled,
        }
    }

    /// The RGB of a Separation or DeviceN colour through its tint transform, for the underlying
    /// space of an uncoloured pattern (§8.7.3.3), which the paint-time pipeline does not resolve.
    fn colorant_space_rgb(&self, space: &Object, components: &[f32], doc: &PdfDocument) -> Option<(f32, f32, f32)> {
        let family = space.as_array()?.first()?.as_name()?;
        if !matches!(family, "Separation" | "DeviceN") || components.is_empty() {
            return None;
        }
        let spaces = HashMap::new();
        let ctx = ResolutionContext::new(doc, &spaces).with_icc_transform_cache(Some(&self.icc_transform_cache));
        let logical = LogicalColor::Spaced {
            space,
            components: smallvec::SmallVec::from_slice(components),
        };
        match crate::rendering::resolution::color::ColorResolver::new().resolve(&logical, &ctx, 1.0) {
            Ok(ResolvedColor::Rgba { r, g, b, .. }) => Some((r, g, b)),
            Ok(ResolvedColor::Cmyk { c, m, y, k, .. }) => Some(cmyk_to_rgb(c, m, y, k)),
            _ => None,
        }
    }

    /// Whether the named fill colour space is a Pattern space (ISO 32000-1
    /// 8.7.3). `gs.fill_color_space` holds the resource name the stream used,
    /// so `/R8 cs` reaching `/Pattern` or `[/Pattern /DeviceRGB]` through a
    /// resource is not literally "Pattern".
    pub(super) fn is_pattern_space(&self, name: &str) -> bool {
        if name == "Pattern" {
            return true;
        }
        match self.color_spaces.get(name) {
            Some(Object::Name(n)) => n == "Pattern",
            Some(Object::Array(a)) => a.first().and_then(|o| o.as_name()) == Some("Pattern"),
            _ => false,
        }
    }

    /// Applies the `cmyk_compose → overprint → spot-mirror → SMask`
    /// post-paint modulator cadence shared by the combo path ops, text
    /// showing, `Do`, and `sh`. Extracted verbatim from the identical
    /// four-`if let` sequence that was duplicated at every one of those call
    /// sites — each modulator still only runs when its snapshot is `Some`,
    /// in the same order as before. ~keep
    fn apply_paint_modulators(
        &mut self,
        pixmap: &mut Pixmap,
        snapshots: PaintModulatorSnapshots,
        coverage: Option<&[u8]>,
        ctx: PaintModulatorContext<'_>,
    ) -> Result<()> {
        if snapshots.spot.is_some() {
            self.record_knockout_shape(ctx.knockout_coverage.or(coverage), ctx.gs, ctx.fill_side);
        } else if let (Some(shape), Some(coverage)) = (self.knockout_shape.as_mut(), ctx.knockout_coverage.or(coverage))
        {
            shape.include(coverage);
        }
        if let Some(snap) = snapshots.cmyk_compose {
            self.apply_cmyk_compose_after_paint(pixmap, &snap, ctx.gs, ctx.doc, ctx.fill_side);
        }
        if let (Some(path), Some(coverage)) = (snapshots.process_path, coverage) {
            let alpha = (0..coverage.len()).map(|pixel| path.alpha.pixel(pixel)[0]);
            self.compose_group_process_path(coverage, alpha, path.source, ctx.gs, ctx.fill_side);
        }
        if let Some(snap) = snapshots.overprint {
            self.apply_overprint_after_paint(pixmap, &snap, ctx.gs, ctx.doc, ctx.fill_side);
        }
        if let Some(mirror) = snapshots.spot {
            let before = match &mirror {
                SpotMirror::Coverage => None,
                SpotMirror::Diff(before) => Some(before),
            };
            self.mirror_spot_paint_into_sidecar_with_coverage(pixmap, before, coverage, ctx.gs, ctx.fill_side);
        }
        if let Some(snapshots) = snapshots.smask {
            self.apply_paint_mask(pixmap, snapshots, ctx)?;
        }
        Ok(())
    }

    /// Applies the sidecar-mirroring post-paint modulator cadence shared by
    /// the plain stroke (`S`) and fill (`f`/`F`) path ops. Extracted
    /// verbatim from the identical five-block sequence that was duplicated
    /// at both call sites. ~keep
    fn apply_sidecar_paint_modulators(
        &mut self,
        pixmap: &mut Pixmap,
        snapshots: SidecarPaintModulatorSnapshots,
        coverage: Option<&[u8]>,
        ctx: PaintModulatorContext<'_>,
    ) -> Result<()> {
        self.record_knockout_shape(coverage, ctx.gs, ctx.fill_side);
        if let Some(snap) = snapshots.cmyk_compose {
            self.apply_cmyk_compose_after_paint_with_coverage(pixmap, &snap, coverage, ctx.gs, ctx.doc, ctx.fill_side);
        }
        if let Some(snap) = snapshots.overprint {
            self.apply_overprint_after_paint_with_coverage(pixmap, &snap, coverage, ctx.gs, ctx.doc, ctx.fill_side);
        }
        if let Some(snap) = snapshots.cmyk_sidecar {
            self.mirror_cmyk_paint_into_sidecar_with_coverage(pixmap, &snap, coverage, ctx.gs, ctx.doc, ctx.fill_side);
        }
        if let Some(snap) = snapshots.rgb_sidecar {
            self.mirror_rgb_paint_into_sidecar_with_coverage(pixmap, &snap, coverage, ctx.gs, ctx.doc, ctx.fill_side);
        }
        self.mirror_spot_paint_into_sidecar_with_coverage(pixmap, None, coverage, ctx.gs, ctx.fill_side);
        if let Some(snapshots) = snapshots.smask {
            self.apply_paint_mask(pixmap, snapshots, ctx)?;
        }
        Ok(())
    }

    /// Execute PDF operators to render content.
    ///
    /// OCG layer exclusion is sourced from `self.options.excluded_layers`;
    /// BDC/EMC operators referencing matching layers cause graphical operators
    /// inside that scope to be silently dropped.
    fn execute_operators(
        &mut self,
        pixmap: &mut Pixmap,
        base_transform: Transform,
        operators: &[Operator],
        doc: &PdfDocument,
        page_num: usize,
        resources: &Object,
    ) -> Result<()> {
        self.execute_operators_with_backdrop(pixmap, base_transform, operators, doc, page_num, resources, None)
    }

    #[allow(clippy::too_many_arguments)]
    fn execute_operators_with_backdrop(
        &mut self,
        pixmap: &mut Pixmap,
        base_transform: Transform,
        operators: &[Operator],
        doc: &PdfDocument,
        page_num: usize,
        resources: &Object,
        mut knockout: Option<&mut KnockoutGroup>,
    ) -> Result<()> {
        // Per-render snapshot lives on `self.excluded_layers_snapshot` (filled
        // by `render_page_with_options`). Recursive calls into this function
        // reuse the same `Arc` without any allocation. We snapshot it as a
        // local `Arc::clone` (cheap pointer copy) so the operator loop below
        // can hold a `&HashSet` reference while still calling `&mut self`
        // methods through the inner match arms. ~keep
        let snapshot: Option<Arc<crate::optional_content::ExcludedLayers>> = self.excluded_layers_snapshot.clone();
        static EMPTY: std::sync::OnceLock<crate::optional_content::ExcludedLayers> = std::sync::OnceLock::new();
        let empty_ref: &crate::optional_content::ExcludedLayers =
            EMPTY.get_or_init(crate::optional_content::ExcludedLayers::new);
        let excluded_layers: &crate::optional_content::ExcludedLayers = snapshot.as_deref().unwrap_or(empty_ref);
        let entry = self.form_entry.take();
        let mut gs_stack = self.seed_operator_graphics_state();
        // §8.10.1: a form starts from the graphics state in force at `Do`. The CTM is already
        // carried by `base_transform`, and a soft mask applies to the form's result, not to
        // each paint inside it, so those are not inherited as data.
        if let Some(parent) = entry.as_ref().and_then(|e| e.gs.as_ref()) {
            let mut seed = parent.clone();
            seed.ctm = Matrix::identity();
            seed.text_matrix = Matrix::identity();
            seed.text_line_matrix = Matrix::identity();
            seed.smask = None;
            *gs_stack.current_mut() = seed;
        }

        // Per-`execute_operators` resolved ExtGState resource dictionary. PDF
        // content streams often invoke `gs<N>` thousands of times per page
        // (vector scatter / contour plots emit one `gs` per marker — a
        // dense plot page can have ~10 000 such calls per Form XObject with
        // ~10 000 unique names because each marker carries its own alpha).
        // Without this hoist, every `gs` op called `doc.resolve_object(...)`
        // which deep-clones the *entire* per-form ExtGState dict (10 000+
        // entries) — that single clone dominated render time. Resolving the
        // resource dict once at the top of the operator loop and keeping a
        // borrow into it collapses the per-`gs` work to a small `get` +
        // resolve of just the inner state dict. ~keep
        let ext_g_state_resolved = match resources {
            Object::Dictionary(rd) => rd.get("ExtGState").and_then(|o| doc.resolve_borrowed(o).ok()),
            _ => None,
        };
        let ext_g_states: Option<&std::collections::HashMap<String, Object>> =
            ext_g_state_resolved.as_deref().and_then(|o| o.as_dict());
        let env = OpEnv {
            base_transform,
            doc,
            page_num,
            resources,
        };
        let mut st = OpLoopState::new(gs_stack, excluded_layers, ext_g_states);
        // Depth 0 carries the caller's clip; `Q` never pops below it.
        if let Some(clip) = entry.and_then(|e| e.clip) {
            st.clip_stack[0] = Some(clip);
        }
        let interrupt = doc.limits().interrupt();
        for (index, op) in operators.iter().enumerate() {
            crate::limits::check_interrupt_at(interrupt, index)?;
            if self.image_selection.is_some_and(|(_, include)| include) {
                if knockout::is_path_paint(op) {
                    apply_pending_clip(
                        &mut st.pending_clip,
                        &mut st.clip_stack,
                        pixmap,
                        base_transform,
                        &st.gs_stack,
                    );
                    st.current_path = PathBuilder::new();
                    continue;
                }
                if matches!(op, Operator::PaintShading { .. }) {
                    continue;
                }
            }
            if matches!(op, Operator::Do { .. }) {
                self.knockout_resources.check_forms()?;
            }
            if is_paint_operator(op) && (self.form_depth > 0 || self.knockout_resources.active()) {
                let pixels = if knockout::is_path_paint(op) {
                    0
                } else {
                    pixmap.data().len() / 4
                };
                self.knockout_resources.paint(pixels)?;
            }
            if let Some(group) = knockout.as_deref_mut() {
                group.before_operator(self, pixmap, op);
            }
            let _raster_workspace = self.reserve_operator_workspace(pixmap, st.gs_stack.current(), op)?;
            #[cfg(test)]
            if is_paint_operator(op) {
                self.paint_operator_calls += 1;
            }
            // While a Type 3 `d1` glyph stencil is being painted, colour-
            // setting operators are ignored so the glyph keeps the current
            // fill colour (ISO 32000-1:2008 §9.6.5.2). ~keep
            if self.type3_fill_lock.is_some() && op.is_color_setting() {
                continue;
            }
            match op {
                Operator::SaveState => self.op_save_state(&mut st),
                Operator::RestoreState => self.op_restore_state(&mut st),
                Operator::Cm { a, b, c, d, e, f } => {
                    let matrix = Matrix {
                        a: *a,
                        b: *b,
                        c: *c,
                        d: *d,
                        e: *e,
                        f: *f,
                    };
                    let current = st.gs_stack.current_mut();
                    // PDF spec ISO 32000-1:2008 §8.3.4: cm concatenates as M_cm × CTM ~keep
                    current.ctm = matrix.multiply(&current.ctm);
                    tracing::trace!(
                        "cm: [{}, {}, {}, {}, {}, {}], CTM now: {:?}",
                        a,
                        b,
                        c,
                        d,
                        e,
                        f,
                        current.ctm
                    );
                }

                Operator::SetFillRgb { r, g, b } => {
                    color_operators::set_fill_rgb(st.gs_stack.current_mut(), *r, *g, *b);
                }
                Operator::SetStrokeRgb { r, g, b } => {
                    color_operators::set_stroke_rgb(st.gs_stack.current_mut(), *r, *g, *b);
                }
                Operator::SetFillGray { gray } => {
                    color_operators::set_fill_gray(st.gs_stack.current_mut(), *gray);
                }
                Operator::SetStrokeGray { gray } => {
                    color_operators::set_stroke_gray(st.gs_stack.current_mut(), *gray);
                }
                Operator::SetFillCmyk { c, m, y, k } => {
                    color_operators::set_fill_cmyk(st.gs_stack.current_mut(), *c, *m, *y, *k);
                }
                Operator::SetStrokeCmyk { c, m, y, k } => {
                    color_operators::set_stroke_cmyk(st.gs_stack.current_mut(), *c, *m, *y, *k);
                }

                Operator::SetFillColorSpace { name } => color_operators::set_fill_color_space(
                    st.gs_stack.current_mut(),
                    name,
                    color_operators::ColorSpaceContext {
                        spaces: &self.color_spaces,
                        doc,
                        transforms: &self.icc_transform_cache,
                    },
                ),
                Operator::SetStrokeColorSpace { name } => color_operators::set_stroke_color_space(
                    st.gs_stack.current_mut(),
                    name,
                    color_operators::ColorSpaceContext {
                        spaces: &self.color_spaces,
                        doc,
                        transforms: &self.icc_transform_cache,
                    },
                ),
                Operator::SetFillColor { components } => self.op_set_fill_color(&mut st, env, components),
                Operator::SetStrokeColor { components } => self.op_set_stroke_color(&mut st, env, components),
                Operator::SetFillColorN { components, name } => {
                    self.op_set_fill_color_n(&mut st, env, components, name.as_deref().map(String::as_str))
                }
                Operator::SetStrokeColorN { components, .. } => self.op_set_stroke_color_n(&mut st, env, components),

                Operator::SetLineWidth { width } => {
                    st.gs_stack.current_mut().line_width = *width;
                }
                Operator::SetLineCap { cap_style } => {
                    st.gs_stack.current_mut().line_cap = *cap_style;
                }
                Operator::SetLineJoin { join_style } => {
                    st.gs_stack.current_mut().line_join = *join_style;
                }
                Operator::SetMiterLimit { limit } => {
                    st.gs_stack.current_mut().miter_limit = *limit;
                }
                Operator::SetDash { array, phase } => {
                    st.gs_stack.current_mut().dash_pattern = (array.clone(), *phase);
                }
                Operator::SetRenderingIntent { intent } => {
                    // ISO 32000-1:2008 §10.7.3 `/RI` operator. Updates
                    // the graphics-state rendering-intent string; the
                    // colour stage reads `gs.rendering_intent` and
                    // dispatches qcms with the matching intent
                    // (`crate::color::RenderingIntent::from_pdf_name`
                    // maps unknown names back to /RelativeColorimetric
                    // per the spec's "unrecognised → relative" rule).
                    // Without this dispatch the parser would update
                    // the operator stream but the gs.rendering_intent
                    // field would stay at its default forever; the
                    // CMYK transform cache would collapse every
                    // intent's paint into a single shared entry. ~keep
                    st.gs_stack.current_mut().rendering_intent = intent.clone();
                }

                Operator::MoveTo { .. }
                | Operator::LineTo { .. }
                | Operator::CurveTo { .. }
                | Operator::CurveToV { .. }
                | Operator::CurveToY { .. }
                | Operator::Rectangle { .. }
                | Operator::ClosePath => {
                    let handled = path_operators::construct(&mut st.current_path, op);
                    debug_assert!(handled, "only path construction operators are dispatched here");
                }

                Operator::Stroke | Operator::CloseStroke => self.op_stroke(pixmap, &mut st, env, op)?,
                Operator::Fill => self.op_fill(pixmap, &mut st, env, op)?,
                Operator::FillStroke | Operator::CloseFillStroke | Operator::CloseFillStrokeEvenOdd => {
                    self.op_fill_stroke(pixmap, &mut st, env, op)?
                }
                Operator::FillEvenOdd | Operator::FillStrokeEvenOdd => {
                    self.op_fill_even_odd(pixmap, &mut st, env, op)?
                }

                // Clipping — suppressed inside an excluded OCG scope. Per PDF
                // spec the clip is a graphics-state side-effect; without
                // gating it, a `W n` issued inside an excluded BDC scope that
                // is not bracketed by `q/Q` would silently restrict subsequent
                // visible content. ~keep
                Operator::ClipNonZero => self.op_clip_non_zero(&mut st),
                Operator::ClipEvenOdd => self.op_clip_even_odd(&mut st),

                Operator::BeginText => self.op_begin_text(&mut st),
                Operator::EndText => self.op_end_text(&mut st),

                Operator::Tc { char_space } => {
                    st.gs_stack.current_mut().char_space = *char_space;
                }
                Operator::Tw { word_space } => {
                    st.gs_stack.current_mut().word_space = *word_space;
                }
                Operator::Tz { scale } => {
                    st.gs_stack.current_mut().horizontal_scaling = *scale;
                }
                Operator::TL { leading } => {
                    st.gs_stack.current_mut().leading = *leading;
                }
                Operator::Ts { rise } => {
                    st.gs_stack.current_mut().text_rise = *rise;
                }
                Operator::Tr { render } => {
                    st.gs_stack.current_mut().render_mode = *render;
                }

                // Text showing — glyphs suppressed inside an excluded OCG layer,
                // but the text matrix still advances so that subsequent visible
                // text inside the same BT/ET paints at the correct X position. ~keep
                Operator::Tj { text } => self.op_tj(pixmap, &mut st, env, text)?,
                Operator::Quote { text } => self.op_quote(pixmap, &mut st, env, text)?,
                Operator::TJ { array } => self.op_tj_array(pixmap, &mut st, env, array)?,
                Operator::DoubleQuote {
                    word_space,
                    char_space,
                    text,
                } => self.op_double_quote(pixmap, &mut st, env, *word_space, *char_space, text)?,

                Operator::Do { name } => self.op_do(pixmap, &mut st, env, name)?,

                // Inline image (`BI ... ID <data> EI`) — §8.9.7. Unlike a
                // `Do`-invoked image XObject, the pixel data sits directly in
                // the content stream (no indirect object, so no encryption
                // and no `/SMask` or `/Mask`, both of which the spec only
                // allows as indirect references). Expand the abbreviated
                // dictionary keys/values into the same shape
                // `extract_image_from_xobject` expects, wrap it in a
                // synthetic `Object::Stream`, and paint it through the same
                // `render_image`/`render_image_mask` used for `Do` images. ~keep
                Operator::InlineImage { dict, data } => self.op_inline_image(pixmap, &mut st, env, dict, data)?,

                Operator::Td { tx, ty } => self.op_td(&mut st, *tx, *ty),
                Operator::TD { tx, ty } => self.op_td_set_leading(&mut st, *tx, *ty),
                Operator::Tm { a, b, c, d, e, f } => {
                    if st.in_text_object {
                        let gs = st.gs_stack.current_mut();
                        gs.text_matrix = Matrix {
                            a: *a,
                            b: *b,
                            c: *c,
                            d: *d,
                            e: *e,
                            f: *f,
                        };
                        gs.text_line_matrix = gs.text_matrix;
                        tracing::trace!(
                            "Tm: [{}, {}, {}, {}, {}, {}], text_matrix now: {:?}",
                            a,
                            b,
                            c,
                            d,
                            e,
                            f,
                            gs.text_matrix
                        );
                    }
                }
                Operator::TStar => self.op_t_star(&mut st),
                Operator::Tf { font, size } => self.op_tf(&mut st, font, *size),

                Operator::SetExtGState { dict_name } => self.op_set_ext_g_state(&mut st, env, dict_name),

                // EndPath (n operator): discard current path without painting,
                // but apply any pending clip. Per PDF spec, W n is the standard
                // way to set a clipping path without filling or stroking.
                // Suppress the clip application inside an excluded OCG scope so
                // the clip doesn't leak past EMC into visible content. ~keep
                Operator::EndPath => self.op_end_path(pixmap, &mut st, env),

                Operator::PaintShading { name } => self.op_paint_shading(pixmap, &mut st, env, name)?,

                Operator::BeginMarkedContent { .. } => {
                    st.marked_content_is_excluded.push(false);
                }
                Operator::BeginMarkedContentDict { tag, properties } => {
                    self.op_begin_marked_content_dict(&mut st, env, tag, properties)
                }
                Operator::EndMarkedContent => self.op_end_marked_content(&mut st),

                _ => {}
            }
        }
        if let Some(group) = knockout {
            group.finish_paint(self, pixmap);
        }

        Ok(())
    }

    /// Render a shading pattern (gradient).
    fn render_shading(
        &self,
        pixmap: &mut Pixmap,
        name: &str,
        transform: Transform,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
    ) -> Result<()> {
        // Look up shading resource. Retain the full resolved object — for
        // mesh shadings (Types 4-7) the geometry lives in the object's
        // stream body, which `as_dict()` alone would drop. ~keep
        let shading_obj = if let Object::Dictionary(res_dict) = resources {
            if let Some(shading_res) = res_dict.get("Shading") {
                let resolved = doc.resolve_borrowed(shading_res)?;
                if let Some(shadings) = resolved.as_dict() {
                    if let Some(sh_obj) = shadings.get(name) {
                        Some(doc.resolve_object(sh_obj)?)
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

        let Some(shading_obj) = shading_obj.filter(|o| o.as_dict().is_some()) else {
            crate::diagnostics::diag_warn!(
                target: crate::LOG_TARGET_ROOT,
                operation = "render_shading",
                error_code = "missing_resource",
                "skipping missing shading resource"
            );
            return Ok(());
        };

        self.render_shading_object(pixmap, &shading_obj, transform, gs, doc, clip_mask)
    }

    /// Intersects the clip with a shading's own `/BBox` (Table 78), a temporary clip applied in
    /// addition to the current one. `None` keeps the caller's clip: no usable box, or a mask that
    /// cannot be allocated, must never paint less than the file asked for. The exception is a box
    /// that cannot be rasterised and lies wholly off the page, which excludes everything (§8.5.4)
    /// and yields an empty mask; a merely enormous box that still reaches the page restricts nothing.
    fn shading_bbox_mask(
        shading: &HashMap<String, Object>,
        pixmap: &Pixmap,
        transform: Transform,
        clip_mask: Option<&tiny_skia::Mask>,
    ) -> Option<tiny_skia::Mask> {
        let array = shading.get("BBox")?.as_array()?;
        if array.len() < 4 {
            return None;
        }
        let number = |i: usize| array.get(i).and_then(obj_to_f32);
        let (x0, y0, x1, y1) = (number(0)?, number(1)?, number(2)?, number(3)?);
        let rect = tiny_skia::Rect::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))?;

        let mut builder = PathBuilder::new();
        builder.push_rect(rect);
        let path = builder.finish()?;
        if !device_bounds_rasterizable(&path, transform) {
            if super::device_bounds_miss_pixmap(&path, transform, pixmap.width(), pixmap.height()) {
                return tiny_skia::Mask::new(pixmap.width(), pixmap.height());
            }
            return None;
        }

        let mut mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;
        guarded_mask_fill_path(&mut mask, &path, tiny_skia::FillRule::Winding, true, transform);
        if let Some(clip) = clip_mask {
            for (value, bound) in mask.data_mut().iter_mut().zip(clip.data().iter()) {
                *value = (*value).min(*bound);
            }
        }
        Some(mask)
    }

    /// Paints an already-resolved shading object. A shading pattern's shading is inline in the
    /// pattern dictionary rather than named in the `Shading` resource, so it enters here directly.
    fn render_shading_object(
        &self,
        pixmap: &mut Pixmap,
        shading_obj: &Object,
        transform: Transform,
        gs: &GraphicsState,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
    ) -> Result<()> {
        let Some(shading) = shading_obj.as_dict().cloned() else {
            return Ok(());
        };
        let shading_obj = Some(shading_obj);

        let bbox_clip = Self::shading_bbox_mask(&shading, pixmap, transform, clip_mask);
        let clip_mask = bbox_clip.as_ref().or(clip_mask);

        let shading_type = shading.get("ShadingType").and_then(|o| o.as_integer()).unwrap_or(0);

        // Pre-resolve gradient endpoint colours through the resolution
        // pipeline for the shading types we migrate (axial=2, radial=3).
        // For both types the endpoint
        // colours live in the shading's `/Function` (Type 2 exponential
        // interpolation puts the endpoints directly in `/C0` and
        // `/C1`; Type 3 stitching wraps a sub-function whose first /
        // last sub-functions carry them). The current inline path reads
        // `/C0` and `/C1` raw and treats them as already-RGB, which
        // silently truncates DeviceCMYK to its first three components
        // and drops Separation tint-transform evaluation entirely. The
        // pipeline-resolved endpoints respect the shading dict's
        // `/ColorSpace`, so a Type 4 Separation `/C0` becomes the
        // function's actual output rather than a `1 - tint` fall-back.
        //
        // Types 1 (function-based) and 4-7 (mesh) carry per-point /
        // per-vertex colours, not endpoints; this wave does NOT migrate
        // them. They fall straight through to the existing inline path,
        // unmodified. ~keep
        let resolved_endpoints = if shading_type == 2 || shading_type == 3 {
            self.pipeline_resolve_shading_endpoints(&shading, gs, doc)
        } else {
            None
        };

        match shading_type {
            2 => self.render_axial_shading(pixmap, &shading, transform, gs, clip_mask, resolved_endpoints),
            3 => self.render_radial_shading(pixmap, &shading, transform, gs, clip_mask, resolved_endpoints),
            1 | 4 | 5 | 6 | 7 => {
                // Mesh (Types 4-7) and function-based (Type 1) shadings are
                // rasterised by the dedicated hand-written backend — they do
                // not map onto a tiny-skia gradient shader. Colours read from
                // the geometry stream (or produced by the shading's optional
                // `/Function`) are routed back through the standard §8.6
                // colour-space resolution path via this closure so DeviceN /
                // Separation / ICCBased colour spaces resolve identically to
                // the axial/radial endpoints. ~keep
                let Some(shading_obj) = shading_obj else {
                    return Ok(());
                };
                let resolved_cs = shading.get("ColorSpace").and_then(|o| doc.resolve_object(o).ok());
                let resolve_color = |comps: &[f32]| -> Option<(f32, f32, f32, f32)> {
                    let cs = resolved_cs.as_ref()?;
                    self.pipeline_resolve_components(doc, &self.color_spaces, cs, comps, gs.fill_alpha)
                };
                crate::rendering::mesh_shading::render_mesh_shading(
                    pixmap,
                    &shading,
                    shading_obj,
                    shading_type,
                    transform,
                    doc,
                    clip_mask,
                    &resolve_color,
                )
            }
            _ => {
                crate::diagnostics::diag_warn!(
                    target: crate::LOG_TARGET_ROOT,
                    operation = "render_shading",
                    error_code = "unsupported_shading_type",
                    shading_type,
                    "skipping unsupported shading"
                );
                Ok(())
            }
        }
    }

    /// Resolve a Type 2 / Type 3 shading dictionary's colour ramp through
    /// the resolution pipeline, sampled across `/Domain`. The shading
    /// dict's `/ColorSpace` selects the colour space and `/Function`
    /// (type 0, 2 or 3) supplies the components. Returns `None` when a
    /// sample can't be resolved (missing `/Function`, unsupported function
    /// type, non-RGBA resolver output, etc.) — the caller falls back to
    /// a black-to-white ramp in that case.
    fn pipeline_resolve_shading_endpoints(
        &self,
        shading: &std::collections::HashMap<String, Object>,
        gs: &GraphicsState,
        doc: &PdfDocument,
    ) -> Option<Vec<(f32, (f32, f32, f32, f32))>> {
        // The shading dict's `/ColorSpace` can be a Name (DeviceRGB,
        // CS1, ...) or an inline Array ([/Separation ... funcRef]).
        // Resolve indirect references so the helper sees the final
        // shape. ~keep
        let cs_obj = shading.get("ColorSpace")?;
        let resolved_cs = doc.resolve_object(cs_obj).ok()?;

        // Per ISO 32000-1 §8.7.4.5.3, axial/radial shadings carry a
        // `/Domain` array on the shading dict (default `[0 1]`) that
        // names the parameter range mapped to the gradient axis.
        // Geometric `t=0` evaluates the function at `Domain[0]` and
        // `t=1` evaluates it at `Domain[1]` — the endpoints aren't
        // necessarily `f(0)` and `f(1)`. ~keep
        let (domain0, domain1) = shading
            .get("Domain")
            .and_then(|o| o.as_array())
            .and_then(|arr| {
                let d0 = arr.first()?;
                let d1 = arr.get(1)?;
                let parse = |o: &Object| -> Option<f32> {
                    match o {
                        Object::Real(v) => Some(*v as f32),
                        Object::Integer(v) => Some(*v as f32),
                        _ => None,
                    }
                };
                Some((parse(d0)?, parse(d1)?))
            })
            .unwrap_or((0.0, 1.0));

        // §8.7.4.5.3 defines the colour at parametric distance t by the shading's function, not by
        // two endpoint colours: /C0 and /C1 are absent from a stitching function over sampled
        // sub-functions, and a sampled ramp need not be monotonic (white to near-black and back to
        // white has white at both ends). Sampling at 1/32 steps keeps the ramp's shape at far less
        // cost than per-pixel evaluation, and evaluating honours the stitching /Encode.
        let func_obj = shading.get("Function")?;
        let resolved_func = doc.resolve_object(func_obj).ok()?;
        const STOPS: usize = 33;
        let mut stops: Vec<(f32, (f32, f32, f32, f32))> = Vec::with_capacity(STOPS);
        for i in 0..STOPS {
            let t = i as f32 / (STOPS - 1) as f32;
            let x = domain0 + (domain1 - domain0) * t;
            let comps = evaluate_pdf_function_at(doc, &resolved_func, x, 0)?;
            let rgba =
                self.pipeline_resolve_components(doc, &self.color_spaces, &resolved_cs, &comps, gs.fill_alpha)?;
            stops.push((t, rgba));
        }
        Some(stops)
    }

    /// Render axial (linear) gradient shading (Type 2).
    ///
    /// `resolved_endpoints`, when `Some`, supplies the pre-resolved RGBA
    /// ramp (parametric position, colour) with `gs.fill_alpha` already
    /// folded in — the resolution-pipeline route produced by
    /// [`Self::pipeline_resolve_shading_endpoints`]. When `None`, the
    /// function falls back to a black-to-white default
    /// (the safety net the legacy inline path used as its outermost
    /// fallback before wave 5).
    fn render_axial_shading(
        &self,
        pixmap: &mut Pixmap,
        shading: &std::collections::HashMap<String, Object>,
        transform: Transform,
        gs: &GraphicsState,
        clip_mask: Option<&tiny_skia::Mask>,
        resolved_endpoints: Option<Vec<(f32, (f32, f32, f32, f32))>>,
    ) -> Result<()> {
        let coords = shading.get("Coords").and_then(|o| o.as_array());
        let coords = match coords {
            Some(c) if c.len() >= 4 => c,
            _ => return Ok(()),
        };
        let get_f = |i: usize| -> f32 {
            match &coords[i] {
                Object::Real(v) => *v as f32,
                Object::Integer(v) => *v as f32,
                _ => 0.0,
            }
        };
        let (x0, y0, x1, y1) = (get_f(0), get_f(1), get_f(2), get_f(3));

        let extend = shading.get("Extend").and_then(|o| o.as_array());
        let (extend_start, extend_end) = if let Some(ext) = extend {
            let e0 = ext.get(0).map(|o| matches!(o, Object::Boolean(true))).unwrap_or(false);
            let e1 = ext.get(1).map(|o| matches!(o, Object::Boolean(true))).unwrap_or(false);
            (e0, e1)
        } else {
            (false, false)
        };

        // Build the two gradient-stop RGBAs from the pipeline's
        // pre-resolved endpoint pair. When the resolver cannot produce
        // an answer (missing /Function, unsupported sub-function type,
        // non-RGBA resolver output) fall back to the
        // black-to-white default that matches the legacy renderer's
        // safety net — render with sensible defaults rather than
        // panicking or rendering nothing. ~keep
        let ramp = shading_gradient_stops(resolved_endpoints, gs.fill_alpha);

        // The axis stays in shading space and the transform rides on the shader: mapping only the
        // endpoints would make the colour bands perpendicular to the axis on the page, which a
        // non-uniform scale or a skew in the CTM or pattern matrix does not preserve. ~keep
        let p0 = tiny_skia::Point { x: x0, y: y0 };
        let p1 = tiny_skia::Point { x: x1, y: y1 };

        // Per ISO 32000-1 §8.7.4.5.3 the `/Extend` array names whether
        // the gradient paints past its geometric endpoints with the
        // adjacent stop colour. tiny-skia's `SpreadMode::Pad` is the
        // `[true true]` behaviour. For the other three combinations
        // the area past the unwanted side must not be painted at all,
        // so we build an extra clip path from the gradient slab and
        // intersect it with the inherited `clip_mask`. ~keep
        let spread = tiny_skia::SpreadMode::Pad;

        // Build an axis-perpendicular slab clip when at least one side
        // is `false`. The slab is the strip between the two
        // perpendicular lines through `p0` and `p1`; for asymmetric
        // `/Extend`, one side of the strip is the page boundary, the
        // other is the perpendicular. ~keep
        let slab_clip_mask =
            build_axial_extend_clip(pixmap, transform, [p0, p1], [extend_start, extend_end], clip_mask);
        let effective_clip = slab_clip_mask.as_ref().or(clip_mask);

        let gradient = tiny_skia::LinearGradient::new(
            tiny_skia::Point { x: p0.x, y: p0.y },
            tiny_skia::Point { x: p1.x, y: p1.y },
            ramp,
            spread,
            transform,
        );

        if let Some(shader) = gradient {
            let mut paint = tiny_skia::Paint::default();
            paint.shader = shader;
            paint.anti_alias = true;
            paint.blend_mode = crate::rendering::pdf_blend_mode_to_skia(&gs.blend_mode);

            let rect = tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32).unwrap();
            let path = PathBuilder::from_rect(rect);
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                effective_clip,
            );
            tracing::trace!(
                "Rendered axial gradient from ({:.1},{:.1}) to ({:.1},{:.1})",
                p0.x,
                p0.y,
                p1.x,
                p1.y
            );
        }

        Ok(())
    }

    /// Render radial gradient shading (Type 3).
    ///
    /// `resolved_endpoints`, when `Some`, supplies the pre-resolved RGBA
    /// ramp (parametric position, colour) with `gs.fill_alpha` already
    /// folded in — the resolution-pipeline route produced by
    /// [`Self::pipeline_resolve_shading_endpoints`]. When `None`, the
    /// function falls back to a black-to-white default (the safety net
    /// the legacy inline path used as its outermost fallback before
    /// wave 5).
    fn render_radial_shading(
        &self,
        pixmap: &mut Pixmap,
        shading: &std::collections::HashMap<String, Object>,
        transform: Transform,
        gs: &GraphicsState,
        clip_mask: Option<&tiny_skia::Mask>,
        resolved_endpoints: Option<Vec<(f32, (f32, f32, f32, f32))>>,
    ) -> Result<()> {
        let coords = shading.get("Coords").and_then(|o| o.as_array());
        let coords = match coords {
            Some(c) if c.len() >= 6 => c,
            _ => return Ok(()),
        };
        let get_f = |i: usize| -> f32 {
            match &coords[i] {
                Object::Real(v) => *v as f32,
                Object::Integer(v) => *v as f32,
                _ => 0.0,
            }
        };
        let (x0, y0, r0, x1, y1, r1) = (get_f(0), get_f(1), get_f(2), get_f(3), get_f(4), get_f(5));

        let extend = shading.get("Extend").and_then(|o| o.as_array());
        let (extend_start, extend_end) = if let Some(ext) = extend {
            let e0 = ext.first().map(|o| matches!(o, Object::Boolean(true))).unwrap_or(false);
            let e1 = ext.get(1).map(|o| matches!(o, Object::Boolean(true))).unwrap_or(false);
            (e0, e1)
        } else {
            (false, false)
        };

        let ramp = shading_gradient_stops(resolved_endpoints, gs.fill_alpha);

        // Per ISO 32000-1 §8.7.4.5.4, the radial gradient interpolates
        // between two circles `(x0, y0, r0)` (the inner / start circle,
        // mapped to the function value at the gradient's `Domain[0]`)
        // and `(x1, y1, r1)` (the outer / end circle, mapped to
        // `Domain[1]`). When `(x0, y0) == (x1, y1)` and `r0 == 0` the
        // result is a familiar centred radial; non-concentric inputs
        // produce off-centre / cone gradients that real PDFs use for
        // highlight, spotlight, and lens effects. ~keep
        let center0 = tiny_skia::Point { x: x0, y: y0 };
        let center1 = tiny_skia::Point { x: x1, y: y1 };
        let (radius0, radius1) = (r0, r1);

        // Per ISO 32000-1 §8.7.4.5.4 the `/Extend` array names whether
        // the gradient paints past the start (inner) and end (outer)
        // circles with the adjacent stop colour. tiny-skia's
        // `SpreadMode::Pad` is the `[true true]` behaviour; for any
        // `false` side we need an explicit clip. For the common
        // `r0 < r1` case `Extend[1]=false` clips outside the outer
        // circle and `Extend[0]=false` clips inside the inner circle. ~keep
        let radial_clip_mask = build_radial_extend_clip(
            pixmap,
            transform,
            (center0, radius0),
            (center1, radius1),
            extend_start,
            extend_end,
            clip_mask,
        );
        let effective_clip = radial_clip_mask.as_ref().or(clip_mask);

        let gradient = tiny_skia::RadialGradient::new(
            tiny_skia::Point {
                x: center0.x,
                y: center0.y,
            },
            radius0, // start_radius (inner circle, in shading space) ~keep
            tiny_skia::Point {
                x: center1.x,
                y: center1.y,
            },
            radius1, // end_radius (outer circle, in shading space) ~keep
            ramp,
            tiny_skia::SpreadMode::Pad,
            transform,
        );

        if let Some(shader) = gradient {
            let mut paint = tiny_skia::Paint::default();
            paint.shader = shader;
            paint.anti_alias = true;
            paint.blend_mode = crate::rendering::pdf_blend_mode_to_skia(&gs.blend_mode);
            let rect = tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32).unwrap();
            let path = PathBuilder::from_rect(rect);
            pixmap.fill_path(
                &path,
                &paint,
                tiny_skia::FillRule::Winding,
                Transform::identity(),
                effective_clip,
            );
            tracing::trace!(
                "Rendered radial gradient from ({:.1},{:.1}) r={:.1} to ({:.1},{:.1}) r={:.1}",
                center0.x,
                center0.y,
                radius0,
                center1.x,
                center1.y,
                radius1,
            );
        }

        Ok(())
    }

    /// Whether the named image XObject's samples are in a Separation or DeviceN space, directly or
    /// as the base of an Indexed space, so that they paint spot colorants (§8.6.6).
    pub(super) fn xobject_paints_spot_colours(&self, name: &str, resources: &Object, doc: &PdfDocument) -> bool {
        let lookup = || -> Option<bool> {
            let (xobj, _) = Self::named_xobject(name, resources, doc).ok()??;
            Some(space_paints_spot_colours(
                xobj.as_dict()?.get("ColorSpace")?,
                resources,
                doc,
            ))
        };
        lookup().unwrap_or(false)
    }

    /// [`Self::xobject_paints_spot_colours`] for the named shading's `/ColorSpace` (§8.7.4.5.1).
    pub(super) fn shading_paints_spot_colours(&self, name: &str, resources: &Object, doc: &PdfDocument) -> bool {
        let lookup = || -> Option<bool> {
            let shadings = doc.resolve_borrowed(resources.as_dict()?.get("Shading")?).ok()?;
            let shading = doc.resolve_object(shadings.as_dict()?.get(name)?).ok()?;
            Some(space_paints_spot_colours(
                shading.as_dict()?.get("ColorSpace")?,
                resources,
                doc,
            ))
        };
        lookup().unwrap_or(false)
    }

    /// The named image XObject and its reference, when `resources` hold one.
    pub(super) fn resolve_image_xobject(
        &self,
        name: &str,
        resources: &Object,
        doc: &PdfDocument,
    ) -> Option<(Arc<Object>, Option<ObjectRef>)> {
        Self::named_xobject(name, resources, doc).ok()?
    }

    /// The named XObject of `resources` and its reference. The `/XObject` dictionary is borrowed
    /// when direct and shared from the object cache when indirect, and so is the XObject: a page
    /// looks up each of the N XObjects it paints here, so a copy of the dictionary per paint grew
    /// the render cost with the square of N (#3910). ~keep
    pub(super) fn named_xobject(
        name: &str,
        resources: &Object,
        doc: &PdfDocument,
    ) -> Result<Option<(Arc<Object>, Option<ObjectRef>)>> {
        let Some(entry) = resources.as_dict().and_then(|dict| dict.get("XObject")) else {
            return Ok(None);
        };
        let shared;
        let xobjects = match entry.as_reference() {
            Some(reference) => {
                shared = doc.load_object_shared(reference)?;
                &*shared
            }
            None => entry,
        };
        let Some(raw) = xobjects.as_dict().and_then(|dict| dict.get(name)) else {
            return Ok(None);
        };
        let reference = raw.as_reference();
        let xobj = match reference {
            Some(reference) => doc.load_object_shared(reference)?,
            None => Arc::new(raw.clone()),
        };
        Ok(Some((xobj, reference)))
    }

    /// Write the tints of an image in a Separation or DeviceN space, directly or as an Indexed
    /// base, into the plates of the colorants it names (§8.6.6.4, §11.7.3). Each colorant's tint is
    /// rendered on its own: the image is repainted with its colour space swapped for DeviceGray
    /// over that colorant's samples, so the scratch raster holds the tint at every pixel with the
    /// image's own coverage and masks. The tint composes into its spot lane, or its process plate
    /// for Cyan, Magenta, Yellow and Black, or every plate for `/All`, in the paint's blend mode at
    /// coverage times the fill alpha, as the spot mirror composes a uniform tint. Without
    /// overprint the process plates the image does not name are erased under it. `shape`, the
    /// image's geometry, joins each lane's knockout shape. ~keep
    #[allow(clippy::too_many_arguments)]
    pub(super) fn mirror_spot_image_into_sidecar(
        &mut self,
        image: &Object,
        image_ref: Option<ObjectRef>,
        transform: Transform,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
        shape: Option<&[u8]>,
    ) {
        let Some(space) = image
            .as_dict()
            .and_then(|dict| dict.get("ColorSpace"))
            .map(|space| resolve_named_space(space, resources, doc))
        else {
            return;
        };
        let Some(plan) = SpotImagePlan::new(&space, resources, doc) else {
            return;
        };
        let budgeted = self.source_image_budget.is_some();
        let mut last_paint = None;
        let mut named = [false; 4];
        for (colorant, name) in plan.colorants.iter().enumerate() {
            let targets = self.tint_targets(name);
            if targets.is_empty() {
                continue;
            }
            let Some((single, single_ref)) = plan.single_colorant_image(image, image_ref, doc, colorant, budgeted)
            else {
                return;
            };
            let Some(paint) = self.rasterise_image_object_paint(
                &single,
                (single_ref, image_ref),
                transform,
                gs,
                doc,
                clip_mask,
                false,
            ) else {
                return;
            };
            if let Some(shape) = shape {
                self.record_lane_shape(shape, name, gs);
            }
            for target in targets {
                if let TintTarget::Process(channel) = target {
                    named[channel] = true;
                }
                self.compose_tint_target(&paint, target, gs, None);
            }
            last_paint = Some(paint);
        }
        if let (Some(paint), false) = (last_paint, gs.fill_overprint) {
            for channel in (0..4).filter(|&channel| !named[channel]) {
                self.compose_tint_target(&paint, TintTarget::Process(channel), gs, Some(0.0));
            }
        }
    }

    /// The plates a colorant's tint writes: its process plate for Cyan, Magenta, Yellow or Black,
    /// every process plate and spot lane for `/All` (§8.6.6.4), else its spot lane when the sidecar
    /// has one. ~keep
    fn tint_targets(&self, colorant: &str) -> Vec<TintTarget> {
        let Some(sidecar) = self.cmyk_sidecar.as_ref() else {
            return Vec::new();
        };
        match colorant {
            "Cyan" => vec![TintTarget::Process(0)],
            "Magenta" => vec![TintTarget::Process(1)],
            "Yellow" => vec![TintTarget::Process(2)],
            "Black" => vec![TintTarget::Process(3)],
            "All" => (0..4)
                .map(TintTarget::Process)
                .chain((0..sidecar.spot_names().len()).map(TintTarget::Lane))
                .collect(),
            _ => sidecar.spot_index(colorant).map(TintTarget::Lane).into_iter().collect(),
        }
    }

    /// A knockout group takes a sampled paint's geometry, not its opacity, as the lane's shape. ~keep
    fn record_lane_shape(&mut self, shape: &[u8], colorant: &str, gs: &GraphicsState) {
        let mut shape_gs = gs.clone();
        shape_gs.fill_spot_inks = vec![(colorant.to_string(), 0.0)];
        self.record_knockout_shape(Some(shape), &shape_gs, true);
    }

    /// Composes `paint`'s tints, or `fixed` at its coverage, into `target` with the paint's blend
    /// mode and fill alpha. ~keep
    fn compose_tint_target(&mut self, paint: &Pixmap, target: TintTarget, gs: &GraphicsState, fixed: Option<f32>) {
        // Only spot lanes substitute /Normal for some modes; process plates take the requested
        // mode (§11.7.4.2). ~keep
        let class = crate::rendering::sidecar::BlendModeClass::from_name(&gs.blend_mode);
        let mode = match (target, class.spot_dispatch()) {
            (TintTarget::Lane(_), crate::rendering::sidecar::SpotBlendDispatch::SubstituteNormal) => "Normal",
            _ => gs.blend_mode.as_str(),
        };
        let opacity = gs.fill_alpha.clamp(0.0, 1.0);
        let Some(sidecar) = self.cmyk_sidecar.as_mut() else {
            return;
        };
        match target {
            TintTarget::Process(channel) => {
                let tints = sidecar.cmyk_mut().iter_mut().skip(channel).step_by(4);
                compose_tint_paint(paint, tints, None, mode, opacity, fixed);
            }
            TintTarget::Lane(lane) => {
                if let Some((plane, painted)) = sidecar.spot_lane_mut(lane) {
                    compose_tint_paint(paint, plane.iter_mut(), Some(painted), mode, opacity, fixed);
                }
            }
        }
    }

    /// The named shading and its one colorant when it is in a Separation space, directly or as a
    /// one-colorant DeviceN, so [`Self::mirror_spot_shading_into_sidecar`] can write its tints.
    /// A multi-colorant shading's function returns all tints at once and keeps the endpoint tints
    /// of [`Self::resolve_shading_spot_inks`]. ~keep
    pub(super) fn single_colorant_shading(
        &self,
        name: &str,
        resources: &Object,
        doc: &PdfDocument,
    ) -> Option<(Object, String)> {
        let shadings = doc.resolve_borrowed(resources.as_dict()?.get("Shading")?).ok()?;
        let shading = doc.resolve_object(shadings.as_dict()?.get(name)?).ok()?;
        let space = resolve_named_space(shading.as_dict()?.get("ColorSpace")?, resources, doc);
        let plan = SpotImagePlan::new(&space, resources, doc)?;
        match (plan.indexed, plan.colorants.as_slice()) {
            (None, [colorant]) => Some((shading, colorant.clone())),
            _ => None,
        }
    }

    /// Write a one-colorant spot shading's tints into the plates [`Self::tint_targets`] names for
    /// it: the shading repainted as DeviceGray, so its function's tint is the gray at every pixel,
    /// composes as [`Self::mirror_spot_image_into_sidecar`] composes an image's (§8.7.4.5,
    /// §11.7.3), and without overprint erases the process plates it does not name. ~keep
    pub(super) fn mirror_spot_shading_into_sidecar(
        &mut self,
        shading: &Object,
        colorant: &str,
        transform: Transform,
        gs: &GraphicsState,
        doc: &PdfDocument,
        clip_mask: Option<&tiny_skia::Mask>,
    ) {
        let targets = self.tint_targets(colorant);
        if targets.is_empty() {
            return;
        }
        let gray_shading = match shading {
            Object::Stream { dict, data } => {
                let mut dict = dict.clone();
                dict.insert("ColorSpace".to_string(), Object::Name("DeviceGray".to_string()));
                Object::Stream {
                    dict,
                    data: data.clone(),
                }
            }
            Object::Dictionary(dict) => {
                let mut dict = dict.clone();
                dict.insert("ColorSpace".to_string(), Object::Name("DeviceGray".to_string()));
                Object::Dictionary(dict)
            }
            _ => return,
        };
        let Some(mut paint) = self.coverage_dimensions().and_then(|(w, h)| Pixmap::new(w, h)) else {
            return;
        };
        let cov_gs = Self::coverage_only_gs(gs);
        let _ = self.render_shading_object(&mut paint, &gray_shading, transform, &cov_gs, doc, clip_mask);
        if self.knockout_shape.is_some() {
            let coverage = Self::extract_alpha_as_coverage(&paint);
            self.record_lane_shape(&coverage, colorant, gs);
        }
        let mut named = [false; 4];
        for target in targets {
            if let TintTarget::Process(channel) = target {
                named[channel] = true;
            }
            self.compose_tint_target(&paint, target, gs, None);
        }
        if !gs.fill_overprint {
            for channel in (0..4).filter(|&channel| !named[channel]) {
                self.compose_tint_target(&paint, TintTarget::Process(channel), gs, Some(0.0));
            }
        }
    }

    /// The current fill pattern when it is a shading (`PatternType 2`) pattern in `resources`.
    fn fill_shading_pattern(
        &self,
        gs: &GraphicsState,
        resources: &Object,
        doc: &PdfDocument,
    ) -> Result<Option<Object>> {
        if !self.is_pattern_space(&gs.fill_color_space) {
            return Ok(None);
        }
        let Some(name) = gs.fill_pattern_name.as_deref() else {
            return Ok(None);
        };
        let Some(group) = resources.as_dict().and_then(|dict| dict.get("Pattern")) else {
            return Ok(None);
        };
        let group = doc.resolve_borrowed(group)?;
        let Some(entry) = group.as_dict().and_then(|map| map.get(name)) else {
            return Ok(None);
        };
        let pattern = doc.resolve_object(entry)?;
        let is_shading = pattern
            .as_dict()
            .is_some_and(|dict| dict.get("PatternType").and_then(|o| o.as_integer()) == Some(2));
        Ok(is_shading.then_some(pattern))
    }

    /// Render a Form XObject by parsing its content stream recursively.
    ///
    /// Per PDF spec §8.10, a Form XObject contains its own content stream,
    /// optional /Matrix transform, and optional /Resources dictionary.
    fn render_form_xobject(
        &mut self,
        pixmap: &mut Pixmap,
        dict: &std::collections::HashMap<String, Object>,
        data: &[u8],
        parent_transform: Transform,
        doc: &PdfDocument,
        page_num: usize,
        parent_resources: &Object,
    ) -> Result<()> {
        self.render_form_xobject_with_invocation(
            pixmap,
            dict,
            data,
            parent_transform,
            doc,
            page_num,
            parent_resources,
            None,
            true,
        )
    }

    /// Draws an annotation appearance stream. Its `/BBox` is not applied as a clip: §12.5.5 scales
    /// the box to fill `/Rect`, so a border stroked on the box boundary is half outside it by
    /// construction, and widget appearances routinely draw exactly that.
    fn render_form_xobject_unclipped(
        &mut self,
        pixmap: &mut Pixmap,
        dict: &std::collections::HashMap<String, Object>,
        data: &[u8],
        parent_transform: Transform,
        doc: &PdfDocument,
        page_num: usize,
        parent_resources: &Object,
    ) -> Result<()> {
        self.render_form_xobject_with_invocation(
            pixmap,
            dict,
            data,
            parent_transform,
            doc,
            page_num,
            parent_resources,
            None,
            false,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_form_xobject_with_invocation(
        &mut self,
        pixmap: &mut Pixmap,
        dict: &HashMap<String, Object>,
        data: &[u8],
        parent_transform: Transform,
        doc: &PdfDocument,
        page_num: usize,
        parent_resources: &Object,
        invocation: Option<FormInvocation<'_>>,
        clip_to_bbox: bool,
    ) -> Result<()> {
        // A form may name itself, directly or through a cycle; the depth bound ends the recursion. ~keep
        let max_form_depth = doc.limits().max_form_depth;
        if self.form_depth >= max_form_depth {
            crate::diagnostics::diag_warn!(
                "Form XObject nesting reached max_form_depth={max_form_depth}; skipping this form"
            );
            return Ok(());
        }
        self.knockout_resources.form()?;
        self.form_depth += 1;
        let result = self.render_form_xobject_nested(
            pixmap,
            dict,
            data,
            parent_transform,
            doc,
            page_num,
            parent_resources,
            invocation,
            clip_to_bbox,
        );
        self.form_depth -= 1;
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn render_form_xobject_nested(
        &mut self,
        pixmap: &mut Pixmap,
        dict: &HashMap<String, Object>,
        data: &[u8],
        parent_transform: Transform,
        doc: &PdfDocument,
        page_num: usize,
        parent_resources: &Object,
        invocation: Option<FormInvocation<'_>>,
        clip_to_bbox: bool,
    ) -> Result<()> {
        let _nested_form = if self.knockout_resources.active() {
            Some(self.knockout_resources.reserve(Some(0))?)
        } else {
            None
        };
        let combined_transform = parent_transform.pre_concat(form_matrix(dict));

        let is_transparency_group = dict
            .get("Group")
            .and_then(|g| g.as_dict())
            .map(|gd| gd.get("S").and_then(|s| s.as_name()) == Some("Transparency"))
            .unwrap_or(false);

        // Borrowed or shared, never copied: forms that inherit or share one /Resources would otherwise
        // copy it, /XObject dictionary included, once per paint (#3910). ~keep
        let shared_resources;
        let form_resources: &Object = match dict.get("Resources") {
            Some(res) => match res.as_reference() {
                Some(reference) => {
                    shared_resources = doc.load_object_shared(reference)?;
                    &shared_resources
                }
                None => res,
            },
            None => parent_resources,
        };

        let operators = match parse_content_stream_for(data, doc.limits()) {
            Ok(ops) => ops,
            Err(e) => {
                return Err(e);
            }
        };

        if is_transparency_group {
            // Per PDF spec 11.6.6: Render transparency group to a separate pixmap,
            // then composite onto the parent. For isolated groups (I=true), the
            // initial backdrop is fully transparent. ~keep
            let is_isolated = dict
                .get("Group")
                .and_then(|g| g.as_dict())
                .and_then(|gd| gd.get("I"))
                .map(|i| match i {
                    Object::Boolean(b) => *b,
                    _ => false,
                })
                .unwrap_or(false);

            // ISO 32000-1:2008 §11.4.6.2 — knockout flag. A knockout group
            // composites each element against the group's initial backdrop
            // rather than against the accumulated paint from earlier
            // elements. Later elements override earlier ones in regions
            // where both contribute. ~keep
            let is_knockout = dict.get("Group").is_some_and(knockout::group_is_knockout);

            tracing::trace!(
                "Rendering transparency group (isolated={}, knockout={})",
                is_isolated,
                is_knockout
            );

            let sidecar_bytes = self.cmyk_sidecar.as_ref().map_or(Some(0), |sidecar| {
                sidecar.cmyk().len().checked_add(sidecar.spot_state().len())
            });
            let _group_workspace = self.knockout_resources.group(pixmap.data().len(), sidecar_bytes)?;
            let full_rect = PixelRect::full(pixmap.width() as usize, pixmap.height() as usize);
            let invocation_clip = invocation.and_then(|context| context.clip);
            let clip_matches_raster =
                invocation_clip.is_none_or(|mask| (mask.width(), mask.height()) == (pixmap.width(), pixmap.height()));
            let bounds = if !clip_matches_raster {
                Some(full_rect)
            } else if clip_to_bbox {
                let mut scan_budget = page_renderer_ops_xobject::FORM_TRANSFER_SCAN_BUDGET;
                if page_renderer_ops_xobject::resources_may_blend_non_finite(
                    doc,
                    form_resources,
                    page_renderer_ops_xobject::FORM_TRANSFER_SCAN_DEPTH,
                    &mut scan_budget,
                ) {
                    Some(full_rect)
                } else {
                    let bbox = form_bbox_rect(dict, doc, combined_transform);
                    form_paint_bounds(pixmap, bbox, combined_transform, invocation_clip)
                }
            } else {
                Some(full_rect)
            };
            let group_rect = self.group_canvas_bounds(pixmap, bounds);
            let cropped = group_rect != full_rect;
            let group_transform =
                combined_transform.post_translate(-(group_rect.left() as f32), -(group_rect.top() as f32));
            let mut group_pixmap = Pixmap::new(group_rect.width() as u32, group_rect.height() as u32)
                .ok_or_else(|| Error::InvalidPdf("Failed to create group pixmap".into()))?;
            #[cfg(test)]
            self.group_canvas_bytes
                .fetch_add(group_pixmap.data().len(), std::sync::atomic::Ordering::Relaxed);
            let parent_lanes = GroupSidecar::capture(self, Some(group_rect));
            let _mask_backdrop_workspace = if invocation.is_some_and(|context| context.gs.smask.is_some()) {
                Some(self.knockout_resources.reserve(Some(pixmap.data().len()))?)
            } else {
                None
            };
            let masked_group = invocation.is_some_and(|context| context.gs.smask.is_some());
            let _shape_workspace = if self.knockout_shape.is_some() {
                let inks = self
                    .cmyk_sidecar
                    .as_ref()
                    .map_or(0, |sidecar| sidecar.spot_names().len());
                Some(
                    self.knockout_resources
                        .reserve(knockout_resources::shape_bytes(pixmap.data().len() / 4, inks))?,
                )
            } else {
                None
            };
            let mut stashed_parent_sidecar = None;
            if cropped {
                let parent = self.cmyk_sidecar.take();
                self.cmyk_sidecar = parent.as_ref().map(|parent_sidecar| {
                    if is_isolated {
                        CmykSidecar::new(
                            group_rect.width() as u32,
                            group_rect.height() as u32,
                            parent_sidecar.spot_names().to_vec(),
                        )
                    } else {
                        crop_sidecar(parent_sidecar, group_rect)
                    }
                });
                stashed_parent_sidecar = Some(parent);
            } else if is_isolated {
                if let Some(parent) = &parent_lanes {
                    parent.clear(self);
                }
            }
            if !is_isolated {
                copy_parent_region(pixmap, &mut group_pixmap, group_rect);
            }
            // Isolated groups start fully transparent (default Pixmap state) ~keep

            let parent_shape = self.knockout_shape.take();
            if parent_shape.is_some() {
                self.knockout_shape = Some(KnockoutShape::new(group_pixmap.width(), group_pixmap.height()));
            }
            // The caller's clip is applied once, when the group is composited; painting under it
            // as well would apply an anti-aliased edge's coverage twice.
            let bbox_clip = clip_to_bbox
                .then(|| form_bbox_clip(dict, doc, &group_pixmap, group_transform))
                .flatten();
            // A group's alpha constant and blend mode apply once, when it is composited
            // (Table 58); inheriting them would apply them a second time inside.
            let group_entry = FormEntry {
                gs: invocation.map(|context| {
                    let mut seed = context.gs.clone();
                    seed.fill_alpha = 1.0;
                    seed.stroke_alpha = 1.0;
                    seed.blend_mode = "Normal".to_string();
                    seed
                }),
                clip: bbox_clip.map(Arc::new),
            };
            let mut work_fallback = None;
            self.form_entry = Some(group_entry.clone());
            let type3_glyphs_left = self.type3_glyphs_left;
            let result = if is_knockout {
                // §11.4.6.2: snapshot the initial backdrop, then composite
                // each element separately against it. The accumulator
                // starts as the backdrop; each paint operator's result is
                // merged in so later paints override earlier ones in
                // overlap regions. ~keep
                self.execute_knockout_group(
                    &mut group_pixmap,
                    group_transform,
                    &operators,
                    doc,
                    page_num,
                    form_resources,
                    None,
                )
                .map(|fallback| {
                    work_fallback = fallback;
                })
            } else {
                self.execute_operators(
                    &mut group_pixmap,
                    group_transform,
                    &operators,
                    doc,
                    page_num,
                    form_resources,
                )
            };
            let mut group_shape = self.knockout_shape.take();
            self.knockout_shape = parent_shape;
            if result.is_err() {
                if let Some(parent) = stashed_parent_sidecar.take() {
                    self.cmyk_sidecar = parent;
                } else if let Some(parent) = &parent_lanes {
                    parent.restore(self);
                }
                return result;
            }
            let recover_source = !is_isolated && invocation.is_some_and(|context| context.gs.blend_mode != "Normal");
            if recover_source {
                let recovered = self.recover_nonisolated_source(
                    pixmap,
                    &mut group_pixmap,
                    parent_lanes.as_ref(),
                    GroupReplay {
                        operators: &operators,
                        transform: group_transform,
                        doc,
                        page_num,
                        resources: form_resources,
                        knockout: is_knockout && work_fallback.is_none(),
                        entry: &group_entry,
                        group_rect,
                        type3_glyphs_left,
                    },
                );
                if let Err(error) = recovered {
                    if let Some(parent) = stashed_parent_sidecar.take() {
                        self.cmyk_sidecar = parent;
                    } else if let Some(parent) = &parent_lanes {
                        parent.restore(self);
                    }
                    return Err(error);
                }
            }
            let source_isolated = is_isolated || recover_source;
            // The parent is untouched until the group is composited, and compositing changes
            // only the pixels the group's result covers, so the soft mask's backdrop is taken
            // here and holds just those.
            let mask_backdrop = masked_group.then(|| {
                let bounds =
                    region_snapshot::group_change_bounds_in(pixmap, &group_pixmap, source_isolated, group_rect);
                self.rgba_snapshot(pixmap, bounds)
            });
            if cropped {
                let group_lanes = self.cmyk_sidecar.take();
                self.cmyk_sidecar = stashed_parent_sidecar.take().unwrap_or(None);
                if let (Some(parent), Some(group_lanes), Some(destination)) =
                    (&parent_lanes, &group_lanes, self.cmyk_sidecar.as_mut())
                {
                    parent.composite_cropped(
                        group_compositing::CroppedPlanes {
                            destination,
                            parent: pixmap,
                            group: &group_pixmap,
                            group_sidecar: group_lanes,
                            group_rect,
                        },
                        invocation,
                        source_isolated,
                    );
                }
            } else if let Some(parent) = &parent_lanes {
                parent.composite(self, pixmap, &group_pixmap, invocation, source_isolated);
            }
            let composed = group_compositing::composite_rgb(
                pixmap,
                &group_pixmap,
                invocation,
                source_isolated,
                &mut self.knockout_resources,
                group_rect,
            );
            if let Err(error) = composed {
                if let Some(parent) = stashed_parent_sidecar.take() {
                    self.cmyk_sidecar = parent;
                } else if let Some(parent) = &parent_lanes {
                    parent.restore(self);
                }
                return Err(error);
            }
            if let (Some(snapshot), Some(context)) = (mask_backdrop.as_ref(), invocation) {
                let (spots, process) = parent_lanes.map(GroupSidecar::into_snapshots).unzip();
                let masked = self.apply_smask_with_cmyk(
                    pixmap,
                    snapshot,
                    spots.as_ref(),
                    process.as_ref(),
                    context.gs,
                    doc,
                    page_num,
                    context.mask_resources,
                    context.mask_transform,
                );
                if !masked? {
                    return Ok(());
                }
            }
            if let (Some(group), Some(clip)) = (group_shape.as_mut(), invocation.and_then(|context| context.clip)) {
                if cropped {
                    let cropped_clip = group_compositing::crop_mask(clip, group_rect);
                    group.clip(&cropped_clip);
                } else {
                    group.clip(clip);
                }
            }
            if let (Some(parent), Some(group)) = (self.knockout_shape.as_mut(), group_shape.as_ref()) {
                if cropped {
                    parent.include_shape_at(group, (group_rect.left(), group_rect.top()));
                } else {
                    parent.include_shape(group);
                }
            }
        } else {
            self.form_entry = Some(FormEntry {
                gs: invocation.map(|context| context.gs.clone()),
                clip: intersect_clips(
                    clip_to_bbox
                        .then(|| form_bbox_clip(dict, doc, pixmap, combined_transform))
                        .flatten(),
                    invocation.and_then(|context| context.clip),
                )
                .map(Arc::new),
            });
            self.execute_operators(pixmap, combined_transform, &operators, doc, page_num, form_resources)?;
        }

        Ok(())
    }

    /// Paints a `PatternType 2` (shading) pattern through a coverage mask. §8.7.4.1 lets a shading
    /// pattern paint with `f`, `S`, `Tj` and image masks; each reduces to coverage plus this. The
    /// shading's coordinates are in pattern space (Table 77), so the pattern matrix rides on
    /// `base_transform` rather than on the CTM in force at the paint. Returns `false` when
    /// `pattern_obj` is not a type 2 pattern, leaving the caller to paint its own way.
    fn paint_shading_pattern_through_mask(
        &self,
        pixmap: &mut Pixmap,
        pattern_obj: &Object,
        base_transform: Transform,
        mask: &tiny_skia::Mask,
        gs: &GraphicsState,
        doc: &PdfDocument,
    ) -> Result<bool> {
        let Some(pattern) = pattern_obj.as_dict() else {
            return Ok(false);
        };
        if pattern.get("PatternType").and_then(|o| o.as_integer()).unwrap_or(1) != 2 {
            return Ok(false);
        }
        let Some(shading_entry) = pattern.get("Shading") else {
            return Ok(false);
        };
        let shading_obj = doc.resolve_object(shading_entry)?;
        let matrix: Vec<f32> = pattern
            .get("Matrix")
            .and_then(|o| o.as_array())
            .map(|array| array.iter().filter_map(obj_to_f32).collect())
            .filter(|values: &Vec<f32>| values.len() == 6)
            .unwrap_or_else(|| vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let pattern_matrix = Transform::from_row(matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5]);
        // §8.7.4.3: the pattern's /ExtGState is in effect only while it is painted. ~keep
        let pattern_gs = pattern.get("ExtGState").and_then(|entry| {
            let parsed = parse_ext_g_state_inner(entry, doc).ok()?;
            let mut temporary = gs.clone();
            parsed.apply(&mut temporary);
            Some(temporary)
        });
        self.render_shading_object(
            pixmap,
            &shading_obj,
            base_transform.pre_concat(pattern_matrix),
            pattern_gs.as_ref().unwrap_or(gs),
            doc,
            Some(mask),
        )?;
        Ok(true)
    }

    /// Whether a text show paints through a fill pattern rather than a solid colour. Render modes 3
    /// and 7 paint nothing (§9.3.6), and the coverage render forces mode 0, so they are excluded:
    /// otherwise every invisible OCR layer under a pattern fill would paint a visible gradient.
    pub(super) fn text_takes_a_fill_pattern(&self, gs: &GraphicsState) -> bool {
        gs.fill_pattern_name.is_some()
            && self.is_pattern_space(&gs.fill_color_space)
            && matches!(gs.render_mode, 0 | 2 | 4 | 6)
    }

    /// Resolves the current fill pattern from `resources` and paints it through `mask` when it is a
    /// shading pattern. The pattern lives in the resources the paint was given, which inside a form
    /// XObject is the form's own dictionary. Returns `false` when there is no shading pattern to
    /// paint; a tiling pattern is a repeated content stream, which a mask cannot serve.
    pub(super) fn paint_pattern_through_mask_from_resources(
        &self,
        pixmap: &mut Pixmap,
        mask: &tiny_skia::Mask,
        base_transform: Transform,
        gs: &GraphicsState,
        doc: &PdfDocument,
        resources: &Object,
    ) -> Result<bool> {
        let Some(name) = gs.fill_pattern_name.as_deref() else {
            return Ok(false);
        };
        let Some(group) = resources.as_dict().and_then(|dict| dict.get("Pattern")) else {
            return Ok(false);
        };
        let group = doc.resolve_borrowed(group)?;
        let Some(entry) = group.as_dict().and_then(|map| map.get(name)) else {
            return Ok(false);
        };
        let pattern_obj = doc.resolve_object(entry)?;
        self.paint_shading_pattern_through_mask(pixmap, &pattern_obj, base_transform, mask, gs, doc)
    }

    fn report_tiling_over_budget(&mut self) {
        if !std::mem::replace(&mut self.tiling_over_budget_reported, true) {
            crate::diagnostics::diag_warn!(
                "tiling patterns reached the page's work limit; further pattern fills are painted flat or left out"
            );
        }
    }

    /// Rasterise a `/PatternType 1` tiling pattern into the current fill
    /// region (ISO 32000-1:2008 §8.7.3).
    ///
    /// A tiling pattern paints a small cell — its own content stream
    /// clipped to `/BBox` — repeated on a lattice spaced by `/XStep` ×
    /// `/YStep` in pattern space. The pattern `/Matrix` maps pattern
    /// space to the default (initial) coordinate system of the pattern's
    /// parent content stream, here taken as `base_transform` (the device
    /// transform in effect before the current CTM), NOT the CTM active at
    /// fill time.
    ///
    /// `/PaintType 1` (coloured) cells supply their own colour; `/PaintType 2`
    /// (uncoloured) cells are painted in the current fill colour
    /// (`gs.fill_color_rgb`).
    ///
    /// Returns `Ok(true)` when the region was painted — either tiled, or
    /// (on a perf/geometry guard) flooded with the cell's average colour —
    /// and `Ok(false)` when the referenced pattern is not a usable tiling
    /// pattern (`/PatternType 2` shading, missing/malformed dict, or an
    /// over-large cell), so the caller paints its normal solid fill.
    /// Never panics and never loops unboundedly.
    #[allow(clippy::too_many_arguments)]
    fn fill_with_tiling_pattern(
        &mut self,
        pixmap: &mut Pixmap,
        path: &tiny_skia::Path,
        base_transform: Transform,
        path_transform: Transform,
        fill_rule: tiny_skia::FillRule,
        clip: Option<&tiny_skia::Mask>,
        gs: &GraphicsState,
        doc: &PdfDocument,
        page_num: usize,
        resources: &Object,
    ) -> Result<bool> {
        if self.pattern_depth >= MAX_PATTERN_DEPTH {
            crate::diagnostics::diag_warn!(
                "Tiling pattern nesting reached MAX_PATTERN_DEPTH={MAX_PATTERN_DEPTH}; using a solid fill"
            );
            return Ok(false);
        }
        self.pattern_depth += 1;
        let result = self.fill_with_tiling_pattern_nested(
            pixmap,
            path,
            base_transform,
            path_transform,
            fill_rule,
            clip,
            gs,
            doc,
            page_num,
            resources,
        );
        self.pattern_depth -= 1;
        result
    }

    #[allow(clippy::too_many_arguments)]
    fn fill_with_tiling_pattern_nested(
        &mut self,
        pixmap: &mut Pixmap,
        path: &tiny_skia::Path,
        base_transform: Transform,
        path_transform: Transform,
        fill_rule: tiny_skia::FillRule,
        clip: Option<&tiny_skia::Mask>,
        gs: &GraphicsState,
        doc: &PdfDocument,
        page_num: usize,
        resources: &Object,
    ) -> Result<bool> {
        // Cap the offscreen cell raster and the tile count so a pathological
        // pattern cannot exhaust memory or spin. Beyond these limits we fall
        // back to a solid flood (average colour) or defer to the caller. ~keep
        const MAX_CELL_PX: u32 = 4096;
        const MAX_TILES: i64 = 1_000_000;

        let Some(pattern_name) = gs.fill_pattern_name.as_deref() else {
            return Ok(false);
        };

        let Some(res_dict) = resources.as_dict() else {
            return Ok(false);
        };
        let Some(pattern_group) = res_dict.get("Pattern") else {
            return Ok(false);
        };
        let pattern_group = doc.resolve_borrowed(pattern_group)?;
        let Some(pattern_map) = pattern_group.as_dict() else {
            return Ok(false);
        };
        let Some(pattern_entry) = pattern_map.get(pattern_name) else {
            return Ok(false);
        };
        let pattern_ref = pattern_entry.as_reference();
        let pattern_obj = doc.resolve_object(pattern_entry)?;
        let Some(pdict) = pattern_obj.as_dict() else {
            return Ok(false);
        };

        let pattern_type = pdict.get("PatternType").and_then(|o| o.as_integer()).unwrap_or(1);
        // §8.7.4.1: a shading pattern paints its gradient through the shape being filled, whose
        // geometry is independent of the gradient's. Painting a flat colour instead would be a
        // wrong result: a coloured pattern is selected by `scn` with no operands, so the flat
        // fallback would use a stale fill colour.
        if pattern_type == 2 {
            let Some(mut mask) = tiny_skia::Mask::new(pixmap.width(), pixmap.height()) else {
                return Ok(false);
            };
            guarded_mask_fill_path(&mut mask, path, fill_rule, true, path_transform);
            if let Some(clip) = clip {
                for (value, bound) in mask.data_mut().iter_mut().zip(clip.data().iter()) {
                    *value = (*value).min(*bound);
                }
            }
            return self.paint_shading_pattern_through_mask(pixmap, &pattern_obj, base_transform, &mask, gs, doc);
        }
        if pattern_type != 1 {
            return Ok(false);
        }
        let paint_type = pdict.get("PaintType").and_then(|o| o.as_integer()).unwrap_or(1);

        let num = |o: &Object| -> Option<f32> {
            o.as_integer()
                .map(|i| i as f32)
                .or_else(|| o.as_real().map(|r| r as f32))
        };
        let read_array = |key: &str, n: usize| -> Option<Vec<f32>> {
            let arr = pdict.get(key)?.as_array()?;
            if arr.len() < n {
                return None;
            }
            arr.iter().take(n).map(&num).collect()
        };

        let Some(bbox) = read_array("BBox", 4) else {
            return Ok(false);
        };
        let x_step = pdict.get("XStep").and_then(num).unwrap_or(bbox[2] - bbox[0]);
        let y_step = pdict.get("YStep").and_then(num).unwrap_or(bbox[3] - bbox[1]);
        let m = read_array("Matrix", 6).unwrap_or_else(|| vec![1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
        let pattern_matrix = Transform::from_row(m[0], m[1], m[2], m[3], m[4], m[5]);

        // Own the pattern's resource dict before releasing the borrow on
        // `pattern_obj` (needed again to decode the stream). ~keep
        let pattern_resources = match pdict.get("Resources") {
            Some(r) => doc.resolve_borrowed(r)?,
            None => crate::document::ResolvedObject::Direct(resources),
        };

        let t = base_transform.pre_concat(pattern_matrix);
        let map = |x: f32, y: f32| -> (f32, f32) { (x * t.sx + y * t.kx + t.tx, x * t.ky + y * t.sy + t.ty) };

        let corners = [
            map(bbox[0], bbox[1]),
            map(bbox[2], bbox[1]),
            map(bbox[2], bbox[3]),
            map(bbox[0], bbox[3]),
        ];
        let (mut cminx, mut cminy, mut cmaxx, mut cmaxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in corners {
            cminx = cminx.min(x);
            cminy = cminy.min(y);
            cmaxx = cmaxx.max(x);
            cmaxy = cmaxy.max(y);
        }
        if ![cminx, cminy, cmaxx, cmaxy].iter().all(|v| v.is_finite()) {
            return Ok(false);
        }
        let cw = (cmaxx - cminx).ceil();
        let ch = (cmaxy - cminy).ceil();
        if !(1.0..=MAX_CELL_PX as f32).contains(&cw) || !(1.0..=MAX_CELL_PX as f32).contains(&ch) {
            return Ok(false);
        }
        let (cw, ch) = (cw as u32, ch as u32);
        // With the budget gone there is no cell to average. A coloured pattern's `scn` sets no fill
        // colour, so only an uncoloured one can fall back to the caller's plain fill. ~keep
        if self.tiling_work >= self.tiling_work_limit {
            self.report_tiling_over_budget();
            return Ok(paint_type == 1);
        }

        // Device step vectors (linear part of `t` applied to the pattern-space
        // step vectors). For an axis-aligned matrix the cross terms are ~0. ~keep
        let step_x = (x_step * t.sx, x_step * t.ky);
        let step_y = (y_step * t.kx, y_step * t.sy);
        let scale = t.sx.abs().max(t.sy.abs()).max(t.kx.abs()).max(t.ky.abs()).max(1e-6);
        let axis_aligned = t.kx.abs() <= 1e-3 * scale && t.ky.abs() <= 1e-3 * scale;
        let step_x_len = step_x.0.hypot(step_x.1);
        let step_y_len = step_y.0.hypot(step_y.1);

        let stream_data = if let Some(r) = pattern_ref {
            doc.decode_stream_with_encryption(&pattern_obj, r)?
        } else {
            doc.decode_stream(&pattern_obj)?
        };
        let cell_ops = match parse_content_stream_for(&stream_data, doc.limits()) {
            Ok(ops) => ops,
            Err(_) => return Ok(false),
        };
        // The floor and the stream length keep many small cells within the same budget. ~keep
        const MIN_CELL_WORK: u64 = 4096;
        let cell_work = (u64::from(cw) * u64::from(ch)).max(MIN_CELL_WORK);
        self.tiling_work = self
            .tiling_work
            .saturating_add(cell_work.saturating_add(stream_data.len() as u64));
        let _pattern_workspace = if self.knockout_shape.is_some() {
            Some(
                self.knockout_resources
                    .pattern(cw as usize * ch as usize, pixmap.data().len())?,
            )
        } else {
            None
        };
        let mut cell = match Pixmap::new(cw, ch) {
            Some(p) => p,
            None => return Ok(false),
        };
        // Map pattern space into the cell pixmap: `t`, shifted so the cell's
        // device min-corner lands at the pixmap origin. ~keep
        let cell_transform = Transform::from_translate(-cminx, -cminy).pre_concat(t);
        // Render the cell with a fresh resource scope and no CMYK sidecar
        // (the sidecar is sized to the page pixmap, not this cell). ~keep
        let saved_sidecar = self.cmyk_sidecar.take();
        let parent_shape = self.knockout_shape.take();
        self.knockout_shape = parent_shape.as_ref().map(|_| KnockoutShape::new(cw, ch));
        let saved_fonts = self.fonts.clone();
        let saved_ext_g_state_fonts = self.ext_g_state_fonts.clone();
        let saved_cs = self.color_spaces.clone();
        let _ = self.load_resources(doc, &pattern_resources);
        let render_res =
            self.execute_operators(&mut cell, cell_transform, &cell_ops, doc, page_num, &pattern_resources);
        self.fonts = saved_fonts;
        self.ext_g_state_fonts = saved_ext_g_state_fonts;
        self.color_spaces = saved_cs;
        self.cmyk_sidecar = saved_sidecar;
        let cell_shape = self.knockout_shape.take();
        self.knockout_shape = parent_shape;
        let mut pattern_shape = cell_shape
            .map(|shape| PatternShape::new(shape, pixmap.width(), pixmap.height()))
            .transpose()?;
        if render_res.is_err() {
            return Ok(false);
        }

        // /PaintType 2 (uncoloured): recolour the cell coverage with the
        // current fill colour, preserving the rendered alpha. ~keep
        if paint_type == 2 {
            let (fr, fg, fb) = gs.fill_color_rgb;
            let (fr, fg, fb) = (
                (fr.clamp(0.0, 1.0) * 255.0) as u32,
                (fg.clamp(0.0, 1.0) * 255.0) as u32,
                (fb.clamp(0.0, 1.0) * 255.0) as u32,
            );
            for px in cell.data_mut().as_chunks_mut::<4>().0 {
                let a = px[3] as u32;
                px[0] = (fr * a / 255) as u8;
                px[1] = (fg * a / 255) as u8;
                px[2] = (fb * a / 255) as u8;
            }
        }

        // Average (premultiplied) cell colour, used both for the geometry
        // fallback and to skip fully-transparent cells. ~keep
        let (mut sr, mut sg, mut sb, mut sa) = (0u64, 0u64, 0u64, 0u64);
        for px in cell.data().as_chunks::<4>().0 {
            sr += px[0] as u64;
            sg += px[1] as u64;
            sb += px[2] as u64;
            sa += px[3] as u64;
        }
        let npix = (cw as u64) * (ch as u64);
        let avg_a = (sa / npix) as u8;
        if avg_a == 0 && paint_type == 1 && pattern_shape.is_none() {
            return Ok(true);
        }
        // Un-premultiply the average to a straight colour for the flood path. ~keep
        let unpremul = |sum: u64| -> u8 {
            if avg_a == 0 {
                0
            } else {
                (((sum / npix) as f32) * 255.0 / avg_a as f32).min(255.0) as u8
            }
        };
        let avg_color = tiny_skia::Color::from_rgba8(unpremul(sr), unpremul(sg), unpremul(sb), avg_a);

        let b = path.bounds();
        let pm = |x: f32, y: f32| -> (f32, f32) {
            (
                x * path_transform.sx + y * path_transform.kx + path_transform.tx,
                x * path_transform.ky + y * path_transform.sy + path_transform.ty,
            )
        };
        let pcorners = [
            pm(b.left(), b.top()),
            pm(b.right(), b.top()),
            pm(b.right(), b.bottom()),
            pm(b.left(), b.bottom()),
        ];
        let (mut rx0, mut ry0, mut rx1, mut ry1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for (x, y) in pcorners {
            rx0 = rx0.min(x);
            ry0 = ry0.min(y);
            rx1 = rx1.max(x);
            ry1 = ry1.max(y);
        }
        let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
        rx0 = rx0.max(0.0);
        ry0 = ry0.max(0.0);
        rx1 = rx1.min(w);
        ry1 = ry1.min(h);
        if rx1 <= rx0 || ry1 <= ry0 {
            return Ok(true); // fill region off-screen — nothing to paint ~keep
        }

        // Geometry guards: rotated/sheared matrix, degenerate or too-dense
        // steps, or an unusable tile count -> flood the path with the cell's
        // average colour instead of tiling. ~keep
        let mut base_paint = tiny_skia::Paint::default();
        base_paint.anti_alias = true;
        let flood = |pixmap: &mut Pixmap| {
            let mut p = base_paint.clone();
            p.set_color(avg_color);
            guarded_fill_path(pixmap, path, &p, fill_rule, path_transform, clip);
        };
        if !axis_aligned
            || x_step.abs() <= f32::EPSILON
            || y_step.abs() <= f32::EPSILON
            || step_x_len < 0.5
            || step_y_len < 0.5
        {
            self.record_pattern_flood_shape(pattern_shape.as_ref(), path, path_transform, fill_rule, clip, gs);
            flood(pixmap);
            return Ok(true);
        }

        let (i_lo, i_hi) = axis_tile_range(rx0, rx1, cminx, cw as f32, step_x.0);
        let (j_lo, j_hi) = axis_tile_range(ry0, ry1, cminy, ch as f32, step_y.1);
        let tile_count = (i_hi as i64 - i_lo as i64 + 1) * (j_hi as i64 - j_lo as i64 + 1);
        // A blit costs what of the cell reaches the page, and never nothing. ~keep
        const MIN_TILE_WORK: u64 = 64;
        let visible = u64::from(cw.min(pixmap.width())) * u64::from(ch.min(pixmap.height()));
        let tile_work = u64::try_from(tile_count)
            .unwrap_or(0)
            .saturating_mul(visible.max(MIN_TILE_WORK));
        let over_budget = tile_work > self.tiling_work_limit.saturating_sub(self.tiling_work);
        if over_budget {
            self.report_tiling_over_budget();
        }
        if tile_count <= 0 || tile_count > MAX_TILES || over_budget {
            self.record_pattern_flood_shape(pattern_shape.as_ref(), path, path_transform, fill_rule, clip, gs);
            flood(pixmap);
            return Ok(true);
        }

        // Build the fill-region mask (path coverage ∩ active clip) once and
        // blit the cell into every lattice position under it. ~keep
        let mut mask = match tiny_skia::Mask::new(pixmap.width(), pixmap.height()) {
            Some(m) => m,
            None => {
                self.record_pattern_flood_shape(pattern_shape.as_ref(), path, path_transform, fill_rule, clip, gs);
                flood(pixmap);
                return Ok(true);
            }
        };
        guarded_mask_fill_path(&mut mask, path, fill_rule, true, path_transform);
        if let Some(c) = clip {
            for (mv, cv) in mask.data_mut().iter_mut().zip(c.data().iter()) {
                *mv = (*mv).min(*cv);
            }
        }

        let blit = PixmapPaint {
            opacity: gs.fill_alpha.clamp(0.0, 1.0),
            // Nearest keeps tile seams crisp for axis-aligned integer-ish steps. ~keep
            quality: tiny_skia::FilterQuality::Nearest,
            ..PixmapPaint::default()
        };
        self.tiling_work = self.tiling_work.saturating_add(tile_work);
        for j in j_lo..=j_hi {
            for i in i_lo..=i_hi {
                doc.limits().check_interrupt()?;
                let px = cminx + i as f32 * step_x.0 + j as f32 * step_y.0;
                let py = cminy + i as f32 * step_x.1 + j as f32 * step_y.1;
                if let Some(shape) = pattern_shape.as_mut() {
                    shape.paint_tile(Transform::from_translate(px, py), &mask);
                }
                pixmap.draw_pixmap(
                    0,
                    0,
                    cell.as_ref(),
                    &blit,
                    Transform::from_translate(px, py),
                    Some(&mask),
                );
            }
        }
        if let Some(shape) = pattern_shape {
            let coverage = Self::extract_alpha_as_coverage(&shape.page);
            self.record_knockout_shape(Some(&coverage), gs, true);
        }
        Ok(true)
    }

    /// The sRGB to OutputIntent CMYK transform [`Self::rgb_to_process`] converts through, or
    /// `None` for the K=0 inverse. Looking it up hashes the whole profile, so a loop over many
    /// colours resolves it once and converts with [`convert_rgb_to_process`]. ~keep
    fn rgb_to_process_transform(
        &mut self,
        gs: &GraphicsState,
        doc: &PdfDocument,
    ) -> Option<Arc<crate::color::SrgbToCmykTransform>> {
        if let Some(profile) = doc.output_intent_cmyk_profile() {
            let intent = crate::color::RenderingIntent::from_pdf_name(&gs.rendering_intent);
            if let Some(transform) = self.icc_transform_cache.get_or_build_srgb_to_cmyk(&profile, intent) {
                return Some(transform);
            }
        }
        // Process-ink separation for the qcms / no-CMM backends: the inverse of
        // the tetralinear `crate::color::cmyk_to_rgb`, so a pure-RGB paint
        // mirrored into the CMYK sidecar and composited back round-trips within
        // the process gamut (an out-of-gamut sRGB paint gamut-compresses). K
        // stays 0 (no black generation). Replaces the additive `(1-R,1-G,1-B)`.
        //
        // When the document catalog DECLARES an /OutputIntents array
        // but `output_intent_cmyk_profile()` returns `None`, the
        // producer asked for a press conversion that we couldn't honour
        // (e.g. profile bytes failed to parse, or no entry carried a
        // /N=4 /DestOutputProfile). Falling through to the K=0 inverse
        // silently degrades press output — the K plane goes empty
        // where the OutputIntent profile would have allocated black
        // ink. Log a one-shot warning so this is observable until
        // upstream lands the proper profile-parse-error diagnostic.
        // When no /OutputIntents declaration is present the K=0
        // fallback is the documented device-RGB behaviour and stays
        // silent. ~keep
        if doc.has_output_intents_declaration() && !self.k_zero_warning_emitted {
            crate::diagnostics::diag_warn!(
                "rgb→cmyk fallback fired with K=0 while document declares \
                 /OutputIntents. Profile lookup returned None (likely an \
                 unparseable /DestOutputProfile stream); press output \
                 will degrade in the K plane. Tracked upstream as \
                 upstream issue #712."
            );
            self.k_zero_warning_emitted = true;
        }
        None
    }

    /// Modulate the destination pixmap's painted contribution by the
    /// soft mask declared on `gs`. The mask is rendered once per call
    /// from the referenced Form XObject; on rendering failure the
    /// snapshot is restored (the paint is suppressed entirely — safer
    /// than leaving the unmodulated paint, which would mis-render
    /// content the author intended to hide).
    ///
    /// Per ISO 32000-1:2008 §11.4.7, for each pixel:
    ///
    /// - `S=Alpha`: `mask_value = form_pixmap.alpha[px]`
    /// - `S=Luminosity`: `mask_value = 0.30 R + 0.59 G + 0.11 B` of form_pixmap
    ///
    /// Optional `/TR` transfer is evaluated on the mask value before
    /// modulation. The destination pixel is updated as a linear blend
    /// between `snapshot` and `pixmap` weighted by the mask:
    /// `dest = mask * pixmap + (1 - mask) * snapshot`.
    fn apply_paint_mask(
        &mut self,
        pixmap: &mut Pixmap,
        mask: PaintMaskSnapshots,
        ctx: PaintModulatorContext<'_>,
    ) -> Result<()> {
        let applied = self.apply_smask_with_cmyk(
            pixmap,
            &mask.rgba,
            mask.spots.as_ref(),
            mask.process.as_ref(),
            ctx.gs,
            ctx.doc,
            ctx.page_num,
            ctx.resources,
            ctx.base_transform,
        );
        if !matches!(&applied, Ok(true)) {
            self.knockout_shape = mask.shape;
        }
        applied.map(|_| ())
    }

    fn apply_smask_with_cmyk(
        &mut self,
        pixmap: &mut Pixmap,
        snapshot: &RgbaSnapshot,
        spot_snapshot: Option<&RegionSnapshot<1>>,
        cmyk_snapshot: Option<&RgbaSnapshot>,
        gs: &GraphicsState,
        doc: &PdfDocument,
        page_num: usize,
        resources: &Object,
        base_transform: Transform,
    ) -> Result<bool> {
        let smask = match gs.smask.as_ref() {
            Some(s) => s.clone(),
            None => return Ok(true),
        };

        // Defend against adversarial cyclic /SMask /G chains: the form
        // referenced by /G can itself declare /SMask on its own
        // content, re-entering this materialisation path. Without a
        // cap recursion is unbounded. At the cap the paint is left
        // unmodulated (the pre-paint snapshot is NOT restored — the
        // caller's paint stays visible) and the recursion unwinds. ~keep
        if self.smask_depth >= MAX_SMASK_DEPTH {
            crate::diagnostics::diag_warn!(
                "SMask materialisation reached MAX_SMASK_DEPTH={}; \
                 likely cyclic /SMask /G chain. Skipping further \
                 modulation on this paint.",
                MAX_SMASK_DEPTH
            );
            return Ok(true);
        }
        self.smask_depth += 1;
        let result = self.apply_smask_after_paint_inner(
            pixmap,
            snapshot,
            spot_snapshot,
            cmyk_snapshot,
            &smask,
            doc,
            page_num,
            resources,
            base_transform,
        );
        self.smask_depth -= 1;
        if !matches!(&result, Ok(true)) {
            snapshot.restore(pixmap.data_mut());
            if let Some(sidecar) = self.cmyk_sidecar.as_mut() {
                if let Some(parent) = spot_snapshot {
                    parent.restore(sidecar.spot_state_mut());
                }
                if let Some(parent) = cmyk_snapshot {
                    parent.restore(sidecar.cmyk_mut());
                }
            }
        }
        result
    }

    fn apply_smask_after_paint_inner(
        &mut self,
        pixmap: &mut Pixmap,
        snapshot: &RgbaSnapshot,
        spot_snapshot: Option<&RegionSnapshot<1>>,
        cmyk_snapshot: Option<&RgbaSnapshot>,
        smask: &crate::content::graphics_state::SoftMaskForm,
        doc: &PdfDocument,
        page_num: usize,
        resources: &Object,
        base_transform: Transform,
    ) -> Result<bool> {
        let track_mask = self.knockout_resources.active();
        let cache_key = (!track_mask).then(|| SmaskAlphaKey {
            form_ref: smask.form_ref,
            subtype: smask.subtype,
            backdrop: smask.backdrop.clone(),
            transfer: smask.transfer.clone(),
            transform: base_transform,
            width: pixmap.width(),
            height: pixmap.height(),
            depth: self.smask_depth,
            form_depth: self.form_depth,
        });
        if let Some(kind) = cache_key
            .as_ref()
            .and_then(|key| self.smask_alpha_cache.as_ref().filter(|cache| cache.key == *key))
            .map(|cache| cache.kind)
        {
            match kind {
                SmaskAlphaKind::Discarded => return Ok(true),
                SmaskAlphaKind::Plane => {
                    if let Some(alpha) = self.knockout_resources.plane() {
                        self.blend_mask_alpha(pixmap, snapshot, spot_snapshot, cmyk_snapshot, &alpha);
                        return Ok(true);
                    }
                    self.smask_alpha_cache = None;
                }
            }
        }

        // Render the Form XObject into a fresh pixmap. The pixmap
        // starts fully transparent for /S /Alpha (the spec default
        // backdrop is the black point, which projects to alpha=0).
        // For /S /Luminosity the optional /BC backdrop pre-fills with
        // the declared colour; absent /BC the spec default is the
        // colour space's black point (also fills with zeros). ~keep
        let mask_workspace = if track_mask {
            Some(self.knockout_resources.reserve(Some(pixmap.data().len()))?)
        } else {
            None
        };
        let w = pixmap.width();
        let h = pixmap.height();
        let mut mask_pixmap = match Pixmap::new(w, h) {
            Some(p) => p,
            None => {
                // Allocation failed — restore the snapshot to avoid
                // emitting an unmasked paint. ~keep
                snapshot.restore(pixmap.data_mut());
                return Ok(false);
            }
        };

        // Resolve the Form XObject. We load it before the /BC pre-fill
        // so the pre-fill can consult the Form's /Group /CS for
        // 5+ component DeviceN backdrops (the n=1/3/4 device-family
        // cases don't need the Group CS — array length disambiguates). ~keep
        let form_obj = match doc.load_object_shared(smask.form_ref) {
            Ok(o) => o,
            Err(_) => {
                snapshot.restore(pixmap.data_mut());
                return Ok(false);
            }
        };

        let (form_dict, form_data) = match &*form_obj {
            Object::Stream { dict, .. } => {
                // Decode through the encryption layer if present, the
                // same way render_form_xobject does at the main
                // dispatch site (page_renderer:2320). ~keep
                let data = doc.decode_stream_with_encryption(&form_obj, smask.form_ref)?;
                (dict.clone(), data)
            }
            _ => {
                snapshot.restore(pixmap.data_mut());
                return Ok(false);
            }
        };

        // For /S /Luminosity, pre-fill with the /BC backdrop if
        // present. The backdrop is in the Group colour space:
        //  - n=1   → /DeviceGray
        //  - n=3   → /DeviceRGB
        //  - n=4   → /DeviceCMYK
        //  - n>=5  → /DeviceN (or /NChannel) declared on the Form's
        //           /Group /CS. Evaluating an /DeviceN backdrop
        //           requires walking the Group /CS tint transform
        //           and projecting the alternate-space colour through
        //           the same path the renderer uses for /Separation /
        //           /DeviceN paints. The helper below handles that. ~keep
        if smask.subtype == crate::content::graphics_state::SoftMaskSubtype::Luminosity {
            if let Some(ref bc) = smask.backdrop {
                let (r, g, b) = match bc.len() {
                    1 => {
                        let v = (bc[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                        (v, v, v)
                    }
                    3 => (
                        (bc[0].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (bc[1].clamp(0.0, 1.0) * 255.0).round() as u8,
                        (bc[2].clamp(0.0, 1.0) * 255.0).round() as u8,
                    ),
                    4 => {
                        let (rf, gf, bf) = cmyk_to_rgb(bc[0], bc[1], bc[2], bc[3]);
                        (
                            (rf * 255.0).round() as u8,
                            (gf * 255.0).round() as u8,
                            (bf * 255.0).round() as u8,
                        )
                    }
                    n if n >= 5 => {
                        // §11.6.5.2 Table 144 + §8.6.6.5: when the
                        // Form group declares DeviceN / NChannel as
                        // its /CS, /BC carries n tints. Evaluate the
                        // group's tint transform on the BC tints and
                        // project the resulting alternate-space colour
                        // to RGB. Falls to (0, 0, 0) (the spec's
                        // black-point default) if the group's CS is
                        // not a recognised DeviceN. ~keep
                        evaluate_devicen_bc_to_rgb(&form_dict, bc, doc).unwrap_or((0, 0, 0))
                    }
                    _ => (0, 0, 0),
                };
                let data = mask_pixmap.data_mut();
                for px in 0..(w * h) as usize {
                    let off = px * 4;
                    data[off] = r;
                    data[off + 1] = g;
                    data[off + 2] = b;
                    data[off + 3] = 255;
                }
            }
        }

        let form_resources_obj = form_dict
            .get("Resources")
            .and_then(|r| doc.resolve_borrowed(r).ok())
            .unwrap_or(crate::document::ResolvedObject::Direct(resources));

        // Render the form using the page's base transform: §11.6.5.2
        // mandates the mask be evaluated in the device space in effect
        // at the host paint, which carries both the DPI scale and the
        // PDF→device y-flip. Using `Transform::identity()` here would
        // leave the mask at PDF user-space (72 dpi, y-up) — mis-scaled
        // and y-flipped relative to the pixmap whenever DPI ≠ 72.
        // The form's /Matrix is still composed on top of `base_transform`
        // by `render_form_xobject`, so the mask remains positioned by
        // its own matrix within the page-aligned device frame. ~keep
        #[cfg(test)]
        {
            self.smask_form_renders += 1;
        }
        let saved_shape = self.knockout_shape.take();
        let saved_sidecar = self.cmyk_sidecar.take();
        self.soft_mask_depth += 1;
        let mask_result = self.render_form_xobject(
            &mut mask_pixmap,
            &form_dict,
            &form_data,
            base_transform,
            doc,
            page_num,
            &form_resources_obj,
        );
        self.soft_mask_depth -= 1;
        self.knockout_shape = saved_shape;
        self.cmyk_sidecar = saved_sidecar;
        mask_result?;

        // A Luminosity group that paints nothing (and has no /BC) derives a
        // mask of 0 everywhere, which would erase the masked content. Every
        // reference engine discards such a mask instead, departing from a
        // literal reading of ISO 32000-1 11.6.5.2; an explicit /BC is a
        // deliberate backdrop and still applies. The pixmap is all zero until
        // the group paints, so "unchanged" means "still all zero". ~keep
        let has_own_resources = form_dict.contains_key("Resources");
        if smask.subtype == crate::content::graphics_state::SoftMaskSubtype::Luminosity
            && smask.backdrop.is_none()
            && mask_pixmap.data().iter().all(|&byte| byte == 0)
        {
            tracing::debug!("luminosity soft-mask group painted nothing; discarding the mask");
            if let Some(key) = cache_key.filter(|_| has_own_resources) {
                self.smask_alpha_cache = Some(SmaskAlphaCache {
                    key,
                    kind: SmaskAlphaKind::Discarded,
                });
            }
            return Ok(true);
        }

        // Resolve /TR transfer function once. The audit fixture uses
        // a Type-2 power function (`N=2` squares the input); the
        // helper below covers Type 2 and falls through to identity
        // for unsupported types. PDF spec §11.4.7 requires identity
        // as the default when /TR is absent. ~keep
        let transfer = smask
            .transfer
            .as_ref()
            .and_then(|tr_obj| doc.resolve_object(tr_obj).ok())
            .and_then(|resolved| parse_transfer_function(doc, &resolved));

        let mask_data = mask_pixmap.data();
        debug_assert_eq!(mask_data.len(), pixmap.data().len());

        // §11.3.3 + §11.7.3: the SMask alpha is a single shape/opacity
        // value per pixel that applies to BOTH process and spot colour
        // components. Compute the per-pixel mask alpha once, then
        // attenuate the visible pixmap (RGB+α) AND, when the sidecar
        // is allocated, every spot lane against its pre-mirror
        // snapshot. ~keep
        let pixel_count = pixmap.data().len() / 4;
        // The alpha plane overlaps the mask pixmap, but starts after the mask form's
        // group and paint reservations have dropped.
        let _mask_and_alpha_workspace = if let Some(mask_workspace) = mask_workspace {
            // Exchange the reservation in place so this phase uses one nesting slot.
            drop(mask_workspace);
            let bytes = pixel_count
                .checked_mul(std::mem::size_of::<f32>())
                .and_then(|alpha| alpha.checked_add(mask_data.len()));
            Some(self.knockout_resources.reserve(bytes)?)
        } else {
            None
        };
        let mut mask_alpha: Vec<f32> = Vec::with_capacity(pixel_count);
        for off in (0..pixel_count * 4).step_by(4) {
            let mut m = match smask.subtype {
                crate::content::graphics_state::SoftMaskSubtype::Alpha => mask_data[off + 3] as f32 / 255.0,
                crate::content::graphics_state::SoftMaskSubtype::Luminosity => {
                    let r = mask_data[off] as f32 / 255.0;
                    let g = mask_data[off + 1] as f32 / 255.0;
                    let b = mask_data[off + 2] as f32 / 255.0;
                    0.30 * r + 0.59 * g + 0.11 * b
                }
            };

            if let Some(ref tf) = transfer {
                m = tf.eval(m).clamp(0.0, 1.0);
            }
            mask_alpha.push(m);
        }

        self.blend_mask_alpha(pixmap, snapshot, spot_snapshot, cmyk_snapshot, &mask_alpha);
        if let Some(key) = cache_key.filter(|_| has_own_resources && !self.smask_cache_refused) {
            self.smask_alpha_cache = None;
            if self.knockout_resources.keep_plane(Arc::new(mask_alpha)) {
                self.smask_alpha_cache = Some(SmaskAlphaCache {
                    key,
                    kind: SmaskAlphaKind::Plane,
                });
            }
        }
        Ok(true)
    }

    /// Blend the painted pixmap, CMYK plane and spot planes against their pre-paint snapshots,
    /// weighted per pixel by `mask_alpha`: `dest = m * painted + (1 - m) * snapshot`.
    ///
    /// The soft mask's alpha modulates the spot lanes as it modulates the process channels: a single
    /// (shape, opacity) per pixel applies to every lane class (§11.7.3). ~keep
    fn blend_mask_alpha(
        &mut self,
        pixmap: &mut Pixmap,
        snapshot: &RgbaSnapshot,
        spot_snapshot: Option<&RegionSnapshot<1>>,
        cmyk_snapshot: Option<&RgbaSnapshot>,
        mask_alpha: &[f32],
    ) {
        blend_region(pixmap.data_mut(), snapshot, mask_alpha);
        let Some(sidecar) = self.cmyk_sidecar.as_mut() else {
            return;
        };
        if let Some(parent) = cmyk_snapshot {
            blend_region(sidecar.cmyk_mut(), parent, mask_alpha);
        }
        if let Some(parent) = spot_snapshot {
            blend_region(sidecar.spot_state_mut(), parent, mask_alpha);
        }
    }

    /// Render annotations for a page.
    fn render_annotations(
        &mut self,
        pixmap: &mut Pixmap,
        base_transform: Transform,
        doc: &PdfDocument,
        page_num: usize,
    ) -> Result<()> {
        let annotations = doc.get_annotations(page_num)?;
        // Reuse the per-render snapshot so we don't deep-clone the HashSet here. ~keep
        let excluded_snapshot: Option<Arc<crate::optional_content::ExcludedLayers>> =
            self.excluded_layers_snapshot.clone();
        for annot in annotations {
            // Per ISO 32000-1 §12.5.2, an annotation dict may carry an /OC
            // entry referencing the OCG/OCMD the annotation belongs to. Skip
            // the annotation entirely if its layer is excluded. ~keep
            if let Some(ref excluded_layers) = excluded_snapshot {
                if let Some(oc_obj) = annot.raw_dict.as_ref().and_then(|d| d.get("OC")) {
                    if crate::optional_content::annotation_is_excluded_in(oc_obj, doc, excluded_layers) {
                        continue;
                    }
                }
            }
            // §12.5.3 Table 165: Hidden and NoView annotations are not displayed.
            if annot.flags.contains(crate::annotation_types::AnnotationFlags::HIDDEN)
                || annot.flags.contains(crate::annotation_types::AnnotationFlags::NO_VIEW)
            {
                continue;
            }
            if let Some(ap_obj) = annot.raw_dict.as_ref().and_then(|d| d.get("AP")) {
                let ap_stream_obj = doc.resolve_object(ap_obj)?;

                // ISO 32000-1 §12.5.5: /N is the normal appearance; /D and /R
                // show only under pointer press or hover, so an /AP without /N
                // draws nothing in a static render. ~keep
                if let Object::Dictionary(ap_dict) = ap_stream_obj {
                    if let Some(n_entry) = ap_dict.get("N") {
                        let n_stream_obj = doc.resolve_object(n_entry)?;
                        // §12.5.5: /N is a stream or a subdictionary of appearance states, in
                        // which case /AS names the one to draw (checkboxes and radio buttons).
                        // Without a state, or with one naming no member, nothing is drawn.
                        let (n_entry, n_stream_obj) = match &n_stream_obj {
                            Object::Dictionary(states) => {
                                let Some(selected) = annot.appearance_state.as_deref().and_then(|s| states.get(s))
                                else {
                                    continue;
                                };
                                match doc.resolve_object(selected) {
                                    Ok(resolved) => (selected.clone(), resolved),
                                    Err(error) => {
                                        tracing::debug!(
                                            "skipping widget appearance state that cannot be read: {error}"
                                        );
                                        continue;
                                    }
                                }
                            }
                            _ => (n_entry.clone(), n_stream_obj),
                        };
                        let n_entry = &n_entry;
                        if let Object::Stream { ref dict, .. } = n_stream_obj {
                            let decoded = if let Some(r) = n_entry.as_reference() {
                                doc.decode_stream_with_encryption(&n_stream_obj, r)
                            } else {
                                doc.decode_stream(&n_stream_obj)
                            };
                            let ap_data = match decoded {
                                Ok(data) => data,
                                Err(error) => {
                                    tracing::debug!("skipping annotation appearance that cannot be decoded: {error}");
                                    continue;
                                }
                            };

                            if let Some(rect) = annot.rect {
                                let annot_transform = match appearance_fit_matrix(dict, &rect) {
                                    Some(fit) => base_transform.pre_concat(fit),
                                    None => base_transform.pre_translate(rect[0] as f32, rect[1] as f32),
                                };

                                let old_fonts = self.fonts.clone();
                                let old_ext_g_state_fonts = self.ext_g_state_fonts.clone();
                                let old_cs = self.color_spaces.clone();
                                if let Some(res) = dict.get("Resources") {
                                    let res_obj = match doc.resolve_borrowed(res) {
                                        Ok(res_obj) => res_obj,
                                        Err(error) => {
                                            tracing::debug!(
                                                "skipping widget appearance whose resources cannot be read: {error}"
                                            );
                                            continue;
                                        }
                                    };
                                    self.load_resources(doc, &res_obj)?;
                                }

                                self.render_form_xobject_unclipped(
                                    pixmap,
                                    &dict,
                                    &ap_data,
                                    annot_transform,
                                    doc,
                                    page_num,
                                    &Object::Dictionary(std::collections::HashMap::new()),
                                )?;

                                self.fonts = old_fonts;
                                self.ext_g_state_fonts = old_ext_g_state_fonts;
                                self.color_spaces = old_cs;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Encode Pixmap to JPEG format.
    fn encode_jpeg(&self, pixmap: &Pixmap) -> Result<Vec<u8>> {
        let width = pixmap.width();
        let height = pixmap.height();
        let data = pixmap.data();

        let mut rgb_data = Vec::with_capacity((width * height * 3) as usize);
        for i in 0..(width * height) as usize {
            let r = data[i * 4] as f32;
            let g = data[i * 4 + 1] as f32;
            let b = data[i * 4 + 2] as f32;
            let a = data[i * 4 + 3] as f32 / 255.0;

            if a > 0.0 {
                rgb_data.push((r / a).min(255.0) as u8);
                rgb_data.push((g / a).min(255.0) as u8);
                rgb_data.push((b / a).min(255.0) as u8);
            } else {
                rgb_data.push(0);
                rgb_data.push(0);
                rgb_data.push(0);
            }
        }

        let img = image::ImageBuffer::<image::Rgb<u8>, _>::from_raw(width, height, rgb_data)
            .ok_or_else(|| Error::InvalidPdf("Failed to create image buffer".to_string()))?;

        let mut output = std::io::Cursor::new(Vec::new());
        img.write_to(&mut output, image::ImageFormat::Jpeg)
            .map_err(|e| Error::InvalidPdf(format!("JPEG encoding failed: {}", e)))?;

        Ok(output.into_inner())
    }

    /// Resolve the colours a path operator needs through the resolution
    /// pipeline and return a `GraphicsState` clone with the resolved RGBA
    /// spliced into the fields the rasteriser reads. Returns `None` when
    /// no side produced an RGBA the composite backend can consume
    /// directly — letting the caller borrow the original `gs` without
    /// allocating a clone.
    ///
    /// Path-fill (`f`/`F`/`f*`), path-stroke (`S`), and path
    /// fill-stroke combos (`B`/`b`/`B*`/`b*`) all flow through this;
    /// each variant of [`PipelinePaintKind`] decides which side(s) to
    /// resolve. Both sides resolve independently — the pipeline keys
    /// all of its side-specific behaviour off `intent.side`, so a Type 4
    /// Separation on the fill side and a plain DeviceRGB on the stroke
    /// side route correctly without contaminating each other.
    ///
    /// Text operators use the sibling
    /// [`Self::pipeline_resolve_text_colors`] — the text rasteriser
    /// already clones `gs` to advance `text_matrix`, so handing it
    /// colour overrides rather than a pre-cloned `GraphicsState` keeps
    /// the text path to one clone per operator instead of two.
    pub(crate) fn pipeline_resolve_paint_gs(
        &self,
        doc: &PdfDocument,
        gs: &GraphicsState,
        kind: PipelinePaintKind,
    ) -> Option<GraphicsState> {
        let (fills, strokes) = match kind {
            // ImageMask paints the stencil with the current fill colour
            // and never reads the stroke side; at this helper layer it
            // is semantically equivalent to PathFill. The variant is
            // kept distinct so the wave-5 separation-backend split can
            // dispatch on it without churning callers. ~keep
            PipelinePaintKind::PathFill | PipelinePaintKind::ImageMask => (true, false),
            PipelinePaintKind::PathStroke => (false, true),
            PipelinePaintKind::PathFillStroke => (true, true),
        };
        // Resolve, then short-circuit when the resolved RGBA already
        // equals the GS field that would supply it inline. For
        // Device-family inputs the resolver always returns Some but
        // the answer is the same colour the inline path would read,
        // so a clone here is wasted work. Skipping it keeps the
        // Device-family case allocation-free — the common path most
        // PDFs take. ~keep
        let fill_rgba = if fills {
            self.pipeline_resolve_rgba(doc, gs, PaintSide::Fill)
                .filter(|c| !rgba_matches(*c, gs.fill_color_rgb, gs.fill_alpha))
        } else {
            None
        };
        let stroke_rgba = if strokes {
            self.pipeline_resolve_rgba(doc, gs, PaintSide::Stroke)
                .filter(|c| !rgba_matches(*c, gs.stroke_color_rgb, gs.stroke_alpha))
        } else {
            None
        };
        if fill_rgba.is_none() && stroke_rgba.is_none() {
            return None;
        }
        #[cfg(test)]
        PIPELINE_GS_CLONES.set(PIPELINE_GS_CLONES.get() + 1);
        let mut spliced = gs.clone();
        if let Some((r, g, b, a)) = fill_rgba {
            spliced.fill_color_rgb = (r, g, b);
            spliced.fill_alpha = a;
        }
        if let Some((r, g, b, a)) = stroke_rgba {
            spliced.stroke_color_rgb = (r, g, b);
            spliced.stroke_alpha = a;
        }
        Some(spliced)
    }

    /// Resolve the text-painting colours through the resolution
    /// pipeline and return them as side-tagged RGBA tuples for the text
    /// rasteriser to splice into its own `current_gs` clone. Returns
    /// `None` when the active `Tr` mode does not require any resolved
    /// side, or when neither side produced an RGBA the composite backend
    /// can consume directly — letting the caller hand the rasteriser
    /// the unmodified `gs` reference.
    ///
    /// Mirrors the side-selection logic of
    /// [`Self::pipeline_resolve_paint_gs`] but returns colours rather
    /// than a `GraphicsState` clone: the text rasteriser already clones
    /// `gs` to walk `text_matrix` per glyph (or per `TJ` element), so
    /// it splices the overrides into that clone — eliminating the
    /// operator-arm-side clone we would otherwise pay on every `Tj` /
    /// `TJ` / `'` / `"`.
    ///
    /// `Tr`-mode handling (ISO 32000-1 §9.3.6 Table 106):
    /// * `0`, `2`, `4`, `6` fill the glyph → resolve fill side.
    /// * `1`, `2`, `5`, `6` stroke the glyph → resolve stroke side.
    /// * `3` is invisible (no painting); skip resolution entirely so
    ///   PDFs that emit text-as-OCR-overlay don't pay any pipeline
    ///   cost.
    pub(crate) fn pipeline_resolve_text_colors(&self, doc: &PdfDocument, gs: &GraphicsState) -> Option<ResolvedColors> {
        if gs.render_mode == 3 {
            return None;
        }
        // Same short-circuit as the path helper: a resolved RGBA that
        // matches the GS field the rasteriser would read inline is a
        // no-op override. Filtering it out lets the operator arm pass
        // `None` straight through and skip the per-element
        // `paint.set_color` write inside `render_text`. ~keep
        let fill = if matches!(gs.render_mode, 0 | 2 | 4 | 6) {
            self.pipeline_resolve_rgba(doc, gs, PaintSide::Fill)
                .filter(|c| !rgba_matches(*c, gs.fill_color_rgb, gs.fill_alpha))
        } else {
            None
        };
        let stroke = if matches!(gs.render_mode, 1 | 2 | 5 | 6) {
            self.pipeline_resolve_rgba(doc, gs, PaintSide::Stroke)
                .filter(|c| !rgba_matches(*c, gs.stroke_color_rgb, gs.stroke_alpha))
        } else {
            None
        };
        let colors = ResolvedColors { fill, stroke };
        if colors.is_empty() { None } else { Some(colors) }
    }

    /// Resolve the active colour for `side` through the resolution pipeline.
    /// Returns `None` when the resolver produces a non-RGBA variant the
    /// composite backend cannot consume directly (per-channel outputs
    /// reserved for separation backends).
    ///
    /// Routes the current colour through [`ResolutionPipeline`], which
    /// handles `Separation`/`DeviceN` colour spaces backed by PostScript
    /// Type 4 tint transforms — the case the inline match arms used to
    /// evaluate as `1.0 - tint` before wave 5 deleted the fallback.
    ///
    /// Fill and stroke share one helper because the only differences are
    /// which `gs` fields supply the colour and which `PaintSide` the
    /// pipeline routes against. The pipeline's colour stage already
    /// keys all of its side-specific behaviour (e.g. alpha fold) off
    /// `intent.side`.
    fn pipeline_resolve_rgba(
        &self,
        doc: &PdfDocument,
        gs: &GraphicsState,
        side: PaintSide,
    ) -> Option<(f32, f32, f32, f32)> {
        let (space_name, components) = match side {
            PaintSide::Fill => (gs.fill_color_space.as_str(), &gs.fill_color_components),
            PaintSide::Stroke => (gs.stroke_color_space.as_str(), &gs.stroke_color_components),
        };
        let resolved_space_obj = self.color_spaces.get(space_name);
        // An uncoloured pattern paints its components in the underlying space (§8.7.3.3). ~keep
        let underlying = resolved_space_obj
            .filter(|_| self.is_pattern_space(space_name))
            .and_then(Object::as_array)
            .and_then(|array| array.get(1));
        if let Some(underlying) = underlying {
            let underlying = doc.resolve_object(underlying).unwrap_or_else(|_| underlying.clone());
            let logical = match underlying.as_name() {
                Some(name) => build_logical_color(name, components, None),
                None => build_logical_color("", components, Some(&underlying)),
            };
            return self.run_pipeline_for_logical(doc, &self.color_spaces, logical, gs, side);
        }
        let logical = build_logical_color(space_name, components, resolved_space_obj);
        self.run_pipeline_for_logical(doc, &self.color_spaces, logical, gs, side)
    }

    /// `gs`-free overload of the colour-resolution path: route an
    /// explicit colour-space + components tuple through the pipeline and
    /// return the resolved RGBA.
    ///
    /// The path/text/image-mask helpers above read their colour inputs
    /// from `gs.fill_color_space` / `gs.fill_color_components` (or the
    /// stroke equivalents). Shading endpoint colours don't live there —
    /// they sit in the shading dictionary's `/Function /C0` and `/C1`
    /// arrays, alongside the shading dictionary's own `/ColorSpace`. The
    /// dispatcher needs to resolve those two endpoints independently
    /// of `gs` so the gradient backend can hand them to the
    /// interpolator as fixed stops. This helper is that hook: caller
    /// supplies the shading's `/ColorSpace` object directly and the
    /// per-endpoint component list; the helper builds the logical
    /// colour, runs it through the pipeline against a synthesised
    /// graphics state carrying only the requested alpha (every other
    /// `gs` field — blend mode, overprint — is irrelevant for endpoint
    /// resolution because the gradient is composited as a single Source
    /// Over fill by the caller), and returns the RGBA.
    ///
    /// Returns `None` only when the resolver produces a non-RGBA variant
    /// (per-channel outputs reserved for separation backends). The
    /// caller is then expected to fall back to its inline behaviour.
    pub(crate) fn pipeline_resolve_components(
        &self,
        doc: &PdfDocument,
        color_spaces: &HashMap<String, Object>,
        space: &Object,
        components: &[f32],
        alpha: f32,
    ) -> Option<(f32, f32, f32, f32)> {
        // Two shapes appear in real PDFs for a shading dict's
        // `/ColorSpace`: a Name (either a Device alias like
        // `/DeviceRGB` or a per-page resource name like `/CS1`), or an
        // inline Array (e.g. `[/Separation /MagentaSpot /DeviceCMYK
        // funcRef]`). `build_logical_color` already handles both via
        // its name + `Option<&Object>` arguments, so this wrapper just
        // dispatches into it; inline arrays get the empty name so the
        // Device-family fast-path doesn't fire. ~keep
        let (space_name, resolved_space): (&str, Option<&Object>) = match space {
            Object::Name(n) => (n.as_str(), color_spaces.get(n.as_str())),
            other => ("", Some(other)),
        };
        let logical = build_logical_color(space_name, components, resolved_space);

        // The pipeline reads `gs.fill_alpha` for fill-side alpha fold.
        // A synthesised default `GraphicsState` patched with `alpha`
        // produces the correct RGBA; overprint / blend plans on the
        // synth gs are produced but discarded — only the colour is
        // returned. ~keep
        let mut synth_gs = GraphicsState::new();
        synth_gs.fill_alpha = alpha;
        self.run_pipeline_for_logical(doc, color_spaces, logical, &synth_gs, PaintSide::Fill)
    }

    /// Core resolver step shared between [`Self::pipeline_resolve_rgba`]
    /// (gs-bound path-side resolution) and
    /// [`Self::pipeline_resolve_components`] (gs-free shading-endpoint
    /// resolution). Builds the [`PaintIntent`], runs the pipeline, and
    /// projects the resolved colour down to an RGBA tuple — returning
    /// `None` for non-RGBA variants the composite backend cannot
    /// consume directly.
    fn run_pipeline_for_logical(
        &self,
        doc: &PdfDocument,
        color_spaces: &HashMap<String, Object>,
        logical: LogicalColor<'_>,
        gs: &GraphicsState,
        side: PaintSide,
    ) -> Option<(f32, f32, f32, f32)> {
        #[cfg(test)]
        PIPELINE_RESOLUTIONS.set(PIPELINE_RESOLUTIONS.get() + 1);
        let pipeline = ResolutionPipeline::new();
        // Document /OutputIntents CMYK profile + page-level
        // /Default[Gray|RGB|CMYK] (§8.6.5.6) + graphics-state rendering
        // intent (§10.7.3) feed the colour stage's ICC dispatch. The
        // `output_intent_cmyk_profile()` accessor already filters for
        // /N=4 and parses the embedded stream; we just hand the Arc
        // (when present) to the context. ~keep
        let output_intent = doc.output_intent_cmyk_profile();
        // Hand the per-page CMYK transform cache to the resolver. The
        // cache lives on `Self` (cleared at render start in
        // `render_page_with_options`); threading it here is what
        // turns the 1000-paint same-colour case from "rebuild qcms
        // transform 1000×" into "cache miss once, hit 999×". ~keep
        let ctx = ResolutionContext::new(doc, color_spaces)
            .with_output_intent(output_intent.as_ref())
            .with_rendering_intent(crate::color::RenderingIntent::from_pdf_name(&gs.rendering_intent))
            .with_defaults(
                color_spaces.get("DefaultGray"),
                color_spaces.get("DefaultRGB"),
                color_spaces.get("DefaultCMYK"),
            )
            .with_icc_transform_cache(Some(&self.icc_transform_cache));
        // No geometry is needed: the colour stage only reads `color`
        // (and reads `gs` for the alpha fold). `ColorOnly` lets the
        // intent express that without conjuring a placeholder path. ~keep
        let intent = PaintIntent {
            kind: PaintKind::ColorOnly,
            side,
            gs,
            color: logical,
            ctm: gs.ctm,
        };
        let cmd = pipeline.resolve(&intent, &ctx, None).ok()?;
        match cmd.color {
            ResolvedColor::Rgba { r, g, b, a } => Some((r, g, b, a)),
            // Genuine DeviceCMYK sources, plus Separation and DeviceN
            // with a DeviceCMYK alternate, emit `Cmyk` so the per-plate
            // backend has the channel decomposition. Project to RGBA
            // via the context-aware CMYK→RGB path: consult the
            // document's /OutputIntents CMYK profile when present, fall
            // back to the process-ink conversion otherwise. ~keep
            ResolvedColor::Cmyk { c, m, y, k, a } => {
                let (r, g, b) = crate::rendering::resolution::color::cmyk_to_rgb_via_intent(c, m, y, k, &ctx);
                Some((r, g, b, a))
            }
            // /ICCBased N=4 with a parseable embedded profile that
            // compiled a usable CMM. Per §8.6.5.5 the embedded profile
            // is THE conversion source for this colour space — it
            // overrides the document /OutputIntents — so the RGB on
            // this variant is already the right composite output. The
            // CMYK side-payload is for the per-plate router only. ~keep
            ResolvedColor::IccCmyk { r, g, b, a, .. } => Some((r, g, b, a)),
            _ => None,
        }
    }
}

/// Per-channel `f32` comparison tolerance used by [`rgba_matches`]. The
/// resolver folds Device-family inputs through the same RGB encoding the
/// inline path uses, so an exact match is the expected case; the
/// epsilon is sized to absorb single-ulp drift from intermediate
/// computations (alpha fold, CMYK → RGB) without admitting an actual
/// colour change. Anything coarser would risk dropping subtle overrides
/// the renderer needs to honour.
const RGBA_MATCH_EPSILON: f32 = 1.0e-6;

/// Single-input single-output transfer function used by `/SMask /TR`.
/// `Identity` is the spec default when `/TR` is absent.
#[derive(Clone, Debug)]
pub(crate) enum SMaskTransfer {
    /// Identity transfer.
    Identity,
    /// `f(x) = C0 + x^N * (C1 - C0)` per §7.10.3 Type 2 functions.
    Type2 {
        /// Lower endpoint of the codomain.
        c0: f32,
        /// Upper endpoint of the codomain.
        c1: f32,
        /// Exponent.
        n: f32,
    },
    /// Type 0 sampled function (§7.10.2). One-dimensional unit-interval
    /// lookup table — the parser materialises the sampled stream into
    /// a `Vec<f32>` so per-pixel evaluation is a single bounded
    /// allocation-free read.
    Type0 {
        /// One sample per /Size[0] entry, decoded to the [0, 1]
        /// output range. Linear interpolation between adjacent entries
        /// evaluates the function at intermediate inputs.
        samples: Vec<f32>,
    },
    /// Type 4 PostScript calculator (§7.10.5). The compiled program
    /// is reused per pixel; `Program` carries no mutable state so
    /// concurrent calls are safe.
    Type4 {
        /// Compiled PostScript program. The caller routes one f64
        /// input through `evaluate` and reads one f64 output.
        program: crate::functions::Program,
    },
    /// Type 3 stitching function (§7.10.4). Combines `k` subfunctions
    /// over disjoint subintervals of `/Domain`. For an SMask /TR the
    /// outer function is 1-input 1-output; each subfunction must also
    /// be 1-input 1-output (verified at parse time). Subfunctions can
    /// themselves be any function type the parser accepts, including
    /// Type 3 — recursive stitching is unusual but spec-legal.
    Type3 {
        /// Subfunctions in domain order. The `Vec`'s heap allocation
        /// breaks the recursive type's would-be infinite size; no
        /// extra `Box` is required (clippy `vec_box`). Length is `k`,
        /// where `k = bounds.len() + 1`.
        subfunctions: Vec<SMaskTransfer>,
        /// `k - 1` boundary values dividing `/Domain` into `k`
        /// subintervals. The i-th subinterval per §7.10.4 step 2 is
        /// `[x0, b0)`, ..., `[b(k-2), x1]` — a boundary value belongs
        /// to the subinterval on its right.
        bounds: Vec<f32>,
        /// `k` pairs of `(e_lo, e_hi)` that linearly remap each
        /// subinterval onto the corresponding subfunction's native
        /// input range. Indexed by subfunction position.
        encode: Vec<(f32, f32)>,
        /// `/Domain` as `(x0, x1)`. Inputs outside this range are
        /// clipped to the nearest endpoint before dispatch.
        domain: (f32, f32),
    },
}

impl SMaskTransfer {
    /// Evaluate the transfer at `x` clamped to its domain `[0, 1]`.
    pub(crate) fn eval(&self, x: f32) -> f32 {
        let x = x.clamp(0.0, 1.0);
        match self {
            SMaskTransfer::Identity => x,
            SMaskTransfer::Type2 { c0, c1, n } => {
                let p = x.powf(*n);
                c0 + p * (c1 - c0)
            }
            SMaskTransfer::Type0 { samples } => {
                // §7.10.2 Type-0 sampled: clamp x to [0, 1] (the
                // domain), encode to sample-index space, linearly
                // interpolate between the two nearest entries. ~keep
                let n = samples.len();
                if n == 0 {
                    return x;
                }
                if n == 1 {
                    return samples[0];
                }
                let pos = x * (n as f32 - 1.0);
                let lo = pos.floor() as usize;
                let hi = (lo + 1).min(n - 1);
                let frac = pos - lo as f32;
                let v = samples[lo] * (1.0 - frac) + samples[hi] * frac;
                v.clamp(0.0, 1.0)
            }
            SMaskTransfer::Type4 { program } => {
                // §7.10.5 PostScript calculator. The compiled program
                // takes one f64 input and emits one f64 output for a
                // /TR function (1→1 per §11.6.5.2 Table 144). Failure
                // modes (stack underflow, runtime budget) fall back
                // to identity rather than panicking; the transfer
                // function is a rendering-time concern and a malformed
                // program should not break the page render. ~keep
                match program.evaluate(&[x as f64]) {
                    Ok(out) if !out.is_empty() => (out[0] as f32).clamp(0.0, 1.0),
                    _ => x,
                }
            }
            SMaskTransfer::Type3 {
                subfunctions,
                bounds,
                encode,
                domain,
            } => {
                // §7.10.4 Type 3 stitching. Steps follow the spec:
                //   1. Clip input to `/Domain` (the outer clamp to
                //      [0, 1] at the top of `eval` already constrains
                //      the SMask /TR input to its [0, 1] range; this
                //      tighter clip enforces the function's own
                //      declared /Domain).
                //   2. Find the subinterval index `i` such that
                //      `b(i-1) <= x < b(i)`, with the convention that
                //      a boundary value belongs to the subinterval on
                //      its right and the final subinterval is
                //      half-open at its upper end (`x >= b(k-2)` →
                //      `i = k-1`).
                //   3. Compute the subinterval bounds and linearly
                //      remap `x` from `[lo_i, hi_i]` to the
                //      subfunction's native input range
                //      `[encode_lo_i, encode_hi_i]`.
                //   4. Evaluate the i-th subfunction at the encoded
                //      input; the result is the function's output.
                //
                // Malformed-input policy: an empty subfunctions vec
                // (which the parser rejects, but defensively guarded
                // here) returns the clipped input unchanged. A
                // zero-width subinterval — possible if a /Bounds entry
                // equals one of its neighbouring endpoints — degenerates
                // the linear remap (division by zero); in that case we
                // use the subfunction's `encode_lo` directly, which is
                // the only well-defined point in the remap. ~keep
                let (x0, x1) = *domain;
                let x_clipped = x.clamp(x0.min(x1), x0.max(x1));
                let k = subfunctions.len();
                if k == 0 {
                    return x_clipped;
                }
                // Step 2: locate subinterval index via the half-open
                // convention. `partition_point` returns the count of
                // bounds strictly ≤ x_clipped; that count IS the
                // subinterval index because every boundary belongs to
                // the right subinterval. ~keep
                let i = bounds.iter().copied().filter(|b| x_clipped >= *b).count().min(k - 1);
                let lo_i = if i == 0 { x0 } else { bounds[i - 1] };
                let hi_i = if i == k - 1 { x1 } else { bounds[i] };
                let (e_lo, e_hi) = encode.get(i).copied().unwrap_or((0.0, 1.0));
                let encoded = if (hi_i - lo_i).abs() <= f32::EPSILON {
                    // Zero-width subinterval — use the encode-lo
                    // endpoint directly. Any input that falls into a
                    // collapsed subinterval is the boundary point
                    // itself, so this is the only spec-coherent choice. ~keep
                    e_lo
                } else {
                    e_lo + (x_clipped - lo_i) * (e_hi - e_lo) / (hi_i - lo_i)
                };
                subfunctions[i].eval(encoded)
            }
        }
    }
}

/// Parse a `/SMask /TR` function. Type 0 (sampled), Type 2 (exponential
/// interpolation), Type 3 (stitching), and Type 4 (PostScript calculator)
/// are recognised per ISO 32000-1:2008 §7.10. Unrecognised function
/// types fall to Identity, the spec default for an absent or
/// unrecognised /TR per §11.4.7.
fn parse_transfer_function(doc: &PdfDocument, obj: &Object) -> Option<SMaskTransfer> {
    let _nesting = crate::nesting::NestingGuard::enter()?;
    // Identity is a Name `/Identity` per Table 109. Anything else
    // should be a function dictionary. ~keep
    if let Some("Identity") = obj.as_name() {
        return Some(SMaskTransfer::Identity);
    }
    let dict = obj.as_dict()?;
    let ft = dict.get("FunctionType").and_then(Object::as_integer)?;
    match ft {
        0 => parse_type0_transfer_function(doc, obj, dict).or(Some(SMaskTransfer::Identity)),
        2 => {
            let c0 = dict
                .get("C0")
                .and_then(|o| o.as_array())
                .and_then(|a| a.first())
                .and_then(|v| {
                    v.as_real()
                        .map(|r| r as f32)
                        .or_else(|| v.as_integer().map(|i| i as f32))
                })
                .unwrap_or(0.0);
            let c1 = dict
                .get("C1")
                .and_then(|o| o.as_array())
                .and_then(|a| a.first())
                .and_then(|v| {
                    v.as_real()
                        .map(|r| r as f32)
                        .or_else(|| v.as_integer().map(|i| i as f32))
                })
                .unwrap_or(1.0);
            let n = dict
                .get("N")
                .and_then(|v| {
                    v.as_real()
                        .map(|r| r as f32)
                        .or_else(|| v.as_integer().map(|i| i as f32))
                })
                .unwrap_or(1.0);
            Some(SMaskTransfer::Type2 { c0, c1, n })
        }
        3 => parse_type3_transfer_function(doc, dict).or(Some(SMaskTransfer::Identity)),
        4 => parse_type4_transfer_function(doc, obj).or(Some(SMaskTransfer::Identity)),
        _ => Some(SMaskTransfer::Identity),
    }
}

/// Decode a Type 0 sampled-function stream into a unit-interval lookup
/// table over the 1-input 1-output domain. Returns `None` for any
/// shape the SMask /TR contract doesn't accept (multi-input or
/// multi-output) so the caller can fall back to Identity. Per
/// §7.10.2:
///  - `/Domain` is a 2-element array `[lo hi]` defining the input
///    range; for /TR this is `[0 1]` by construction.
///  - `/Range` is a 2-element array defining the output range; for
///    /TR this is `[0 1]` by construction.
///  - `/Size` is a 1-element array `[N]` — N sample positions.
///  - `/BitsPerSample` is the bit count per packed sample (1/2/4/8/
///    12/16/24/32). We accept the canonical 8-bit case the SMask /TR
///    samples-as-LUT pattern uses; deeper depths fall to None.
///  - `/Encode` defaults to `[0 Size[0]-1]` and `/Decode` defaults to
///    `/Range`. We honour the defaults; explicit overrides for /TR
///    are rare but supported via the standard linear remap.
fn parse_type0_transfer_function(
    doc: &PdfDocument,
    obj: &Object,
    dict: &std::collections::HashMap<String, Object>,
) -> Option<SMaskTransfer> {
    // Single-input single-output only. /TR per §11.6.5.2 Table 144 is
    // a 1→1 function; reject anything else so we don't silently
    // mishandle a malformed N→M sampled function. ~keep
    let domain_len = dict
        .get("Domain")
        .and_then(|o| o.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let range_len = dict
        .get("Range")
        .and_then(|o| o.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    if domain_len != 2 || range_len != 2 {
        return None;
    }
    let size_arr = dict.get("Size").and_then(|o| o.as_array())?;
    if size_arr.len() != 1 {
        return None;
    }
    let size = size_arr.first().and_then(Object::as_integer)? as usize;
    if size == 0 || size > 65_536 {
        return None;
    }
    let bps = dict.get("BitsPerSample").and_then(Object::as_integer).unwrap_or(8);
    if bps != 8 {
        // Only the 8-bit packing is honoured. Other depths land at
        // Identity to keep the parser simple; a real-world /TR rarely
        // uses anything other than 8-bit samples. ~keep
        return None;
    }
    let stream_bytes = match obj {
        Object::Stream { .. } => doc.decode_stream(obj).ok()?,
        _ => return None,
    };
    if stream_bytes.len() < size {
        return None;
    }
    // /Decode default = /Range; /Encode default = [0 Size-1]. For the
    // canonical /TR shape both defaults apply, so the raw sample byte
    // /255 IS the unit-interval LUT value. ~keep
    let dec_lo;
    let dec_hi;
    if let Some(arr) = dict.get("Decode").and_then(|o| o.as_array()) {
        if arr.len() != 2 {
            return None;
        }
        dec_lo = obj_to_f32(arr.first()?)?;
        dec_hi = obj_to_f32(arr.get(1)?)?;
    } else {
        let r = dict.get("Range").and_then(|o| o.as_array())?;
        dec_lo = obj_to_f32(r.first()?)?;
        dec_hi = obj_to_f32(r.get(1)?)?;
    }
    let max_sample_value = 255.0; // bps=8 above ~keep
    let mut samples: Vec<f32> = Vec::with_capacity(size);
    for i in 0..size {
        let raw = stream_bytes[i] as f32;
        let v = dec_lo + (raw / max_sample_value) * (dec_hi - dec_lo);
        samples.push(v.clamp(0.0, 1.0));
    }
    Some(SMaskTransfer::Type0 { samples })
}

/// Compile a Type 4 PostScript calculator stream as a transfer
/// function. The /SMask /TR contract is 1-input 1-output per
/// §11.6.5.2 Table 144; we route through the existing crate-private
/// `Program` evaluator which already serves Separation / DeviceN tint
/// transforms. Returns `None` when the stream isn't a Stream object,
/// the parse fails (orphan procedure body, unknown operator), or the
/// program advertises a multi-input/multi-output shape that doesn't
/// match a transfer function.
fn parse_type4_transfer_function(doc: &PdfDocument, obj: &Object) -> Option<SMaskTransfer> {
    let dict = obj.as_dict()?;
    let domain_len = dict
        .get("Domain")
        .and_then(|o| o.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let range_len = dict
        .get("Range")
        .and_then(|o| o.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    // §7.10.5: Type 4 requires Domain and Range. /TR is 1→1. ~keep
    if domain_len != 2 || range_len != 2 {
        return None;
    }
    let stream_bytes = match obj {
        Object::Stream { .. } => doc.decode_stream(obj).ok()?,
        _ => return None,
    };
    let program = crate::functions::Program::compile(&stream_bytes).ok()?;
    Some(SMaskTransfer::Type4 { program })
}

/// Parse a Type 3 stitching function (§7.10.4) as a transfer function.
/// A stitching function combines `k` subfunctions over disjoint
/// subintervals of `/Domain`, dispatching the input through whichever
/// subfunction's subinterval contains it after a linear remap. The
/// SMask /TR contract is 1-input 1-output (§11.6.5.2 Table 144), so
/// the outer function's `/Domain` is a 2-element array and each
/// subfunction must itself parse as a 1-input 1-output transfer.
///
/// Required entries per Table 39:
///  - `/Domain [x0 x1]` — 2-element array.
///  - `/Functions [f0 ... f(k-1)]` — array of `k` subfunctions, each
///    parsed recursively (any type the dispatcher accepts is valid).
///  - `/Bounds [b0 ... b(k-2)]` — `k - 1` boundary values dividing
///    `/Domain` into `k` subintervals; per §7.10.4 the spec requires
///    `x0 < b0 < b1 < ... < b(k-2) < x1`. We do NOT enforce strict
///    monotonicity here: a zero-width subinterval (e.g. `b(j-1) ==
///    b(j)`, or a boundary equal to an endpoint) is malformed but
///    spec-permitted; the `eval` arm handles the zero-width case by
///    using the subfunction's `encode_lo` directly.
///  - `/Encode [e0_lo e0_hi ... e(k-1)_lo e(k-1)_hi]` — `2k` values
///    mapping each subinterval to its subfunction's native input range.
///
/// Returns `None` for any shape the /TR contract rejects:
/// multi-input outer function, mismatched `/Bounds` or `/Encode`
/// arity, a subfunction that fails to parse, or zero subfunctions.
/// The caller falls back to Identity on `None`.
fn parse_type3_transfer_function(
    doc: &PdfDocument,
    dict: &std::collections::HashMap<String, Object>,
) -> Option<SMaskTransfer> {
    // Outer /Domain must be 1-input (2 values) for a /TR function. ~keep
    let domain_arr = dict.get("Domain").and_then(|o| o.as_array())?;
    if domain_arr.len() != 2 {
        return None;
    }
    let x0 = obj_to_f32(domain_arr.first()?)?;
    let x1 = obj_to_f32(domain_arr.get(1)?)?;

    // /Functions — recursively parse each subfunction. Subfunctions
    // can be indirect refs so we resolve before recursing. ~keep
    let funcs_arr = dict.get("Functions").and_then(|o| o.as_array())?;
    if funcs_arr.is_empty() {
        return None;
    }
    let k = funcs_arr.len();
    let mut subfunctions: Vec<SMaskTransfer> = Vec::with_capacity(k);
    for f in funcs_arr {
        let resolved = doc.resolve_object(f).ok()?;
        let parsed = parse_transfer_function(doc, &resolved)?;
        subfunctions.push(parsed);
    }

    // /Bounds — k-1 entries. ~keep
    let bounds_arr = dict.get("Bounds").and_then(|o| o.as_array())?;
    if bounds_arr.len() != k - 1 {
        return None;
    }
    let mut bounds: Vec<f32> = Vec::with_capacity(k - 1);
    for b in bounds_arr {
        bounds.push(obj_to_f32(b)?);
    }

    // /Encode — 2k entries (k pairs of (lo, hi)). ~keep
    let encode_arr = dict.get("Encode").and_then(|o| o.as_array())?;
    if encode_arr.len() != 2 * k {
        return None;
    }
    let mut encode: Vec<(f32, f32)> = Vec::with_capacity(k);
    for i in 0..k {
        let lo = obj_to_f32(encode_arr.get(2 * i)?)?;
        let hi = obj_to_f32(encode_arr.get(2 * i + 1)?)?;
        encode.push((lo, hi));
    }

    Some(SMaskTransfer::Type3 {
        subfunctions,
        bounds,
        encode,
        domain: (x0, x1),
    })
}

fn obj_to_f32(o: &Object) -> Option<f32> {
    o.as_real()
        .map(|r| r as f32)
        .or_else(|| o.as_integer().map(|i| i as f32))
}

/// Evaluate a /BC backdrop colour whose component count is 5 or more,
/// against the Form XObject's /Group /CS = /DeviceN (or /NChannel).
/// Returns the RGB byte triple after the DeviceN tint transform runs
/// and the alternate-space result projects to RGB.
///
/// Per ISO 32000-1:2008 §11.6.5.2 Table 144 + §8.6.6.5 (DeviceN colour
/// spaces): the BC entry consists of `n` numbers (one per group CS
/// component), and the renderer must evaluate the group's tint
/// transform to project the BC tints into the alternate colour space
/// before any further conversion.
///
/// Returns `None` when:
///  - the Form has no /Group dict, or
///  - the Group has no /CS entry, or
///  - the CS is not a /DeviceN array, or
///  - the tint transform evaluator fails to produce a result.
fn evaluate_devicen_bc_to_rgb(
    form_dict: &std::collections::HashMap<String, Object>,
    bc: &[f32],
    doc: &PdfDocument,
) -> Option<(u8, u8, u8)> {
    let group_obj = form_dict.get("Group")?;
    let group_resolved = doc.resolve_object(group_obj).ok()?;
    let group_dict = group_resolved.as_dict()?;
    let cs_obj = group_dict.get("CS")?;
    let cs_resolved = doc.resolve_object(cs_obj).ok()?;
    let cs_arr = match &cs_resolved {
        Object::Array(arr) => arr,
        _ => return None,
    };
    let type_name = cs_arr.first().and_then(|o| o.as_name())?;
    if type_name != "DeviceN" && type_name != "NChannel" {
        return None;
    }
    let alt_cs_obj = cs_arr.get(2)?;
    let func_obj = cs_arr.get(3)?;
    let func_resolved = doc.resolve_object(func_obj).ok()?;
    let func_dict = func_resolved.as_dict()?;

    let altspace_values: Vec<f32> = evaluate_bc_tint_function(doc, &func_resolved, func_dict, bc)?;

    // Resolve the alternate space (Name → fast path, Array → typed
    // closed-form projection per §8.6.5.2-5 / §8.6.5.5). ~keep
    let alt_resolved = doc.resolve_object(alt_cs_obj).ok()?;
    let (r, g, b) = project_bc_altspace_to_rgb(doc, &alt_resolved, &altspace_values)?;

    Some((
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
    ))
}

/// Evaluate a DeviceN tint-transform function for /BC backdrop
/// resolution, dispatching across PDF function types 0/2/3/4.
///
/// Per ISO 32000-1:2008 §7.10:
///  - **Type 0** (sampled, §7.10.2) — n-dimensional sampled function;
///    evaluated by N-linear interpolation of the surrounding 2^n
///    nearest samples in the packed CLUT stream.
///  - **Type 2** (exponential, §7.10.3) — 1→m; only `bc[0]` reaches the
///    function (Type 2 inputs are scalar by spec).
///  - **Type 3** (stitching, §7.10.4) — 1→m; only `bc[0]` reaches the
///    outer function; the per-subinterval dispatch recurses into any
///    subfunction type the parser accepts.
///  - **Type 4** (PostScript calculator, §7.10.5) — n→m via the
///    crate-private `Program` evaluator.
fn evaluate_bc_tint_function(
    doc: &PdfDocument,
    func_resolved: &Object,
    func_dict: &std::collections::HashMap<String, Object>,
    bc: &[f32],
) -> Option<Vec<f32>> {
    let _nesting = crate::nesting::NestingGuard::enter()?;
    let func_type = func_dict.get("FunctionType").and_then(Object::as_integer)?;
    match func_type {
        0 => evaluate_type0_multi(func_resolved, func_dict, bc, doc.limits()),
        2 => Some(evaluate_type2_multi(func_dict, bc.first().copied().unwrap_or(0.0))),
        3 => evaluate_type3_multi(doc, func_dict, bc.first().copied().unwrap_or(0.0)),
        4 => {
            let bytes = match func_resolved {
                Object::Stream { .. } => doc.decode_stream(func_resolved).ok()?,
                _ => return None,
            };
            let program = crate::functions::Program::compile(&bytes).ok()?;
            let inputs: Vec<f64> = bc.iter().map(|&v| v as f64).collect();
            let result = program.evaluate(&inputs).ok()?;
            Some(result.into_iter().map(|v| v as f32).collect())
        }
        _ => None,
    }
}

/// Evaluate a Type 2 (exponential interpolation) function with scalar
/// input `x`, returning the per-output samples per §7.10.3:
/// `y_j = C0_j + x^N · (C1_j - C0_j)`.
fn evaluate_type2_multi(dict: &std::collections::HashMap<String, Object>, x: f32) -> Vec<f32> {
    let n_pow = dict
        .get("N")
        .and_then(|o| o.as_real().or_else(|| o.as_integer().map(|i| i as f64)))
        .unwrap_or(1.0) as f32;
    let c0 = dict.get("C0").and_then(|o| o.as_array());
    let c1 = dict.get("C1").and_then(|o| o.as_array());
    let len = c0.map(|a| a.len()).max(c1.map(|a| a.len())).unwrap_or(1);
    let x_pow = if n_pow == 1.0 { x } else { x.powf(n_pow) };
    let mut out = Vec::with_capacity(len);
    for j in 0..len {
        let c0j = c0.and_then(|a| a.get(j)).and_then(obj_to_f32).unwrap_or(0.0);
        let c1j = c1.and_then(|a| a.get(j)).and_then(obj_to_f32).unwrap_or(1.0);
        out.push(c0j + x_pow * (c1j - c0j));
    }
    out
}

/// Evaluate a Type 3 (stitching) function with scalar input `x` per
/// §7.10.4. Recursively evaluates the subfunction containing `x` and
/// returns its per-output samples. Subfunctions can be any function
/// type the dispatcher accepts (Type 0/2/3/4); cyclic Type 3 ⊃ Type 3
/// chains are unusual but spec-legal and supported via the recursive
/// call back into `evaluate_bc_tint_function`.
fn evaluate_type3_multi(
    doc: &PdfDocument,
    dict: &std::collections::HashMap<String, Object>,
    x: f32,
) -> Option<Vec<f32>> {
    let domain_arr = dict.get("Domain").and_then(|o| o.as_array())?;
    if domain_arr.len() != 2 {
        return None;
    }
    let x0 = obj_to_f32(domain_arr.first()?)?;
    let x1 = obj_to_f32(domain_arr.get(1)?)?;

    let funcs_arr = dict.get("Functions").and_then(|o| o.as_array())?;
    if funcs_arr.is_empty() {
        return None;
    }
    let k = funcs_arr.len();

    let bounds_arr = dict.get("Bounds").and_then(|o| o.as_array())?;
    if bounds_arr.len() != k - 1 {
        return None;
    }
    let mut bounds: Vec<f32> = Vec::with_capacity(k - 1);
    for b in bounds_arr {
        bounds.push(obj_to_f32(b)?);
    }

    let encode_arr = dict.get("Encode").and_then(|o| o.as_array())?;
    if encode_arr.len() != 2 * k {
        return None;
    }

    let x_clipped = x.clamp(x0.min(x1), x0.max(x1));
    let i = bounds.iter().copied().filter(|b| x_clipped >= *b).count().min(k - 1);
    let lo_i = if i == 0 { x0 } else { bounds[i - 1] };
    let hi_i = if i == k - 1 { x1 } else { bounds[i] };
    let e_lo = obj_to_f32(encode_arr.get(2 * i)?)?;
    let e_hi = obj_to_f32(encode_arr.get(2 * i + 1)?)?;
    let encoded = if (hi_i - lo_i).abs() <= f32::EPSILON {
        e_lo
    } else {
        e_lo + (x_clipped - lo_i) * (e_hi - e_lo) / (hi_i - lo_i)
    };

    let sub_obj = funcs_arr.get(i)?;
    let sub_resolved = doc.resolve_object(sub_obj).ok()?;
    let sub_dict = sub_resolved.as_dict()?;
    evaluate_bc_tint_function(doc, &sub_resolved, sub_dict, &[encoded])
}

/// Cap on the number of sampled-function input dimensions we'll evaluate.
/// Real-world DeviceN colorant counts top out around 8 (the same ceiling
/// `resolution/color.rs` applies to its own Type 0 evaluator); `2^8 = 256`
/// corner samples per evaluation keeps multilinear interpolation cheap while
/// still covering every DeviceN tint transform seen in practice. A `/Domain`
/// array longer than this is rejected rather than looping `2^N` corners for
/// an attacker-controlled `N` — the `/Size` and stream-length guards do not
/// bound `N` on their own, because an all-ones `/Size` makes a one-byte
/// sample stream satisfy them at any dimension count, and at `N >= 64` the
/// `1usize << N` corner count overflows outright.
const MAX_SAMPLED_FUNCTION_DIMS: usize = 8;

/// Evaluates a PDF function at one point of its domain (§7.10): types 0, 2 and 3. Type 4 returns
/// `None`, leaving the caller's fallback. `depth` bounds stitching recursion.
fn evaluate_pdf_function_at(doc: &PdfDocument, func: &Object, t: f32, depth: u8) -> Option<Vec<f32>> {
    const MAX_FUNCTION_DEPTH: u8 = 8;
    if depth > MAX_FUNCTION_DEPTH {
        return None;
    }
    let dict = func.as_dict()?;
    let function_type = dict.get("FunctionType").and_then(|o| o.as_integer())?;
    let numbers = |key: &str| -> Option<Vec<f32>> {
        dict.get(key)
            .and_then(|o| o.as_array())
            .map(|array| array.iter().map(|o| obj_to_f32(o).unwrap_or(0.0)).collect())
    };
    let domain = numbers("Domain").unwrap_or_else(|| vec![0.0, 1.0]);
    let d0 = domain.first().copied().unwrap_or(0.0);
    let d1 = domain.get(1).copied().unwrap_or(1.0);
    let t = t.clamp(d0.min(d1), d0.max(d1));

    match function_type {
        0 => evaluate_type0_multi(func, dict, &[t], doc.limits()),
        // Table 40: y_j = C0_j + x^N (C1_j - C0_j) with x the input itself, not its position
        // within /Domain.
        2 => {
            let c0 = numbers("C0").unwrap_or_else(|| vec![0.0]);
            let c1 = numbers("C1").unwrap_or_else(|| vec![1.0]);
            let exponent = dict.get("N").and_then(obj_to_f32).unwrap_or(1.0);
            let k = t.powf(exponent);
            let range = numbers("Range").filter(|range| range.len() >= 2 && range.len() % 2 == 0);
            Some(
                c0.iter()
                    .zip(c1.iter())
                    .enumerate()
                    .map(|(j, (a, b))| {
                        let value = a + k * (b - a);
                        match range
                            .as_ref()
                            .and_then(|range| Some((*range.get(2 * j)?, *range.get(2 * j + 1)?)))
                        {
                            Some((low, high)) if low <= high => value.clamp(low, high),
                            _ => value,
                        }
                    })
                    .collect(),
            )
        }
        // §7.10.4: /Bounds partitions /Domain; the sub-domain holding t is remapped onto the
        // matching /Encode pair before its sub-function is evaluated.
        3 => {
            let functions = dict.get("Functions").and_then(|o| o.as_array())?;
            if functions.is_empty() {
                return None;
            }
            let bounds = numbers("Bounds").unwrap_or_default();
            if bounds.len() + 1 != functions.len() {
                return None;
            }
            let encode = numbers("Encode").unwrap_or_default();
            let k = bounds
                .iter()
                .position(|b| t < *b)
                .unwrap_or(functions.len() - 1)
                .min(functions.len() - 1);
            let lo = if k == 0 { d0 } else { bounds[k - 1] };
            let hi = if k >= bounds.len() { d1 } else { bounds[k] };
            let e0 = encode.get(2 * k).copied().unwrap_or(0.0);
            let e1 = encode.get(2 * k + 1).copied().unwrap_or(1.0);
            let span = hi - lo;
            let u = if span.abs() < f32::EPSILON {
                e0
            } else {
                e0 + (t - lo) * (e1 - e0) / span
            };
            let sub = doc.resolve_object(functions.get(k)?).ok()?;
            evaluate_pdf_function_at(doc, &sub, u, depth + 1)
        }
        _ => None,
    }
}

/// Gradient stops for a shading's sampled colour ramp. `None` (a missing or unsupported
/// `/Function`) falls back to black-to-white so an unreadable shading still paints.
fn shading_gradient_stops(
    resolved: Option<Vec<(f32, (f32, f32, f32, f32))>>,
    fill_alpha: f32,
) -> Vec<tiny_skia::GradientStop> {
    let ramp = match resolved {
        Some(ramp) if ramp.len() >= 2 => ramp,
        _ => vec![(0.0, (0.0, 0.0, 0.0, fill_alpha)), (1.0, (1.0, 1.0, 1.0, fill_alpha))],
    };
    ramp.into_iter()
        .map(|(t, (r, g, b, a))| {
            tiny_skia::GradientStop::new(
                t,
                tiny_skia::Color::from_rgba(r, g, b, a).unwrap_or(tiny_skia::Color::BLACK),
            )
        })
        .collect()
}

/// Evaluate a Type 0 (sampled) function with n-dimensional input `bc`
/// per §7.10.2.
///
/// The sampled function is stored as a packed stream of m·∏Size_i
/// samples; each sample is a `BitsPerSample`-bit unsigned value laid
/// out in row-major order with input dimension 0 varying fastest. We
/// linearly remap each input via `Encode` to a continuous sample index,
/// then n-linearly interpolate among the 2^n surrounding integer-grid
/// samples and finally remap the per-output samples through `Decode`
/// into the function's output range.
///
/// Returns `None` for any shape the evaluator cannot satisfy: missing
/// /Size or /Range, /BitsPerSample outside the canonical 8-bit case
/// (other depths are spec-legal but rare for tint transforms; rejecting
/// the call lets the caller report unsupported), input arity mismatch,
/// more input dimensions than [`MAX_SAMPLED_FUNCTION_DIMS`], stream too
/// short, or any malformed array.
fn evaluate_type0_multi(
    obj: &Object,
    dict: &std::collections::HashMap<String, Object>,
    bc: &[f32],
    limits: &ResourceLimits,
) -> Option<Vec<f32>> {
    let domain_arr = dict.get("Domain").and_then(|o| o.as_array())?;
    let range_arr = dict.get("Range").and_then(|o| o.as_array())?;
    if domain_arr.len() % 2 != 0 || range_arr.len() % 2 != 0 {
        return None;
    }
    let n_in = domain_arr.len() / 2;
    let n_out = range_arr.len() / 2;
    if n_in == 0 || n_out == 0 || bc.len() < n_in || n_in > MAX_SAMPLED_FUNCTION_DIMS {
        return None;
    }

    // `clamp` panics on reversed or NaN bounds, and both arrays come from the document.
    for [lo, hi] in domain_arr.as_chunks::<2>().0.iter().chain(range_arr.as_chunks::<2>().0) {
        let (lo, hi) = (obj_to_f32(lo)?, obj_to_f32(hi)?);
        if lo.partial_cmp(&hi).is_none_or(|order| order.is_gt()) {
            return None;
        }
    }

    let size_arr = dict.get("Size").and_then(|o| o.as_array())?;
    if size_arr.len() != n_in {
        return None;
    }
    let mut sizes: Vec<usize> = Vec::with_capacity(n_in);
    let mut total_samples: usize = 1;
    for s in size_arr {
        let v = s.as_integer()? as usize;
        if v == 0 {
            return None;
        }
        sizes.push(v);
        total_samples = total_samples.checked_mul(v)?;
    }
    total_samples = total_samples.checked_mul(n_out)?;

    let bps = dict.get("BitsPerSample").and_then(Object::as_integer).unwrap_or(8);
    if bps != 8 {
        // §7.10.2 admits 1/2/4/8/12/16/24/32. We accept the canonical
        // 8-bit case used by every tint-transform PDF observed in the
        // wild. Wider depths fall through to None so the caller can
        // record the unsupported case (currently the only consumer is
        // /BC, which records via parent dispatch). ~keep
        return None;
    }
    let max_sample = 255.0_f32;

    let bytes = match obj {
        Object::Stream { .. } => obj.decode_stream_data_with_limits(limits).ok()?,
        _ => return None,
    };
    if bytes.len() < total_samples {
        return None;
    }

    // Encode: linearly remap each domain input to a continuous index
    // in `[0, Size_i - 1]`. Defaults to `[0 Size_i - 1]` per spec. ~keep
    let encode_arr = dict.get("Encode").and_then(|o| o.as_array());
    let mut encoded_idx: Vec<f32> = Vec::with_capacity(n_in);
    for i in 0..n_in {
        let d_lo = obj_to_f32(domain_arr.get(2 * i)?)?;
        let d_hi = obj_to_f32(domain_arr.get(2 * i + 1)?)?;
        let (e_lo, e_hi) = if let Some(arr) = encode_arr {
            if arr.len() == 2 * n_in {
                (obj_to_f32(arr.get(2 * i)?)?, obj_to_f32(arr.get(2 * i + 1)?)?)
            } else {
                (0.0, (sizes[i] - 1) as f32)
            }
        } else {
            (0.0, (sizes[i] - 1) as f32)
        };
        let x = bc[i].clamp(d_lo, d_hi);
        let mapped = if (d_hi - d_lo).abs() <= f32::EPSILON {
            e_lo
        } else {
            e_lo + (x - d_lo) * (e_hi - e_lo) / (d_hi - d_lo)
        };
        let clamped = mapped.clamp(0.0, (sizes[i] - 1) as f32);
        encoded_idx.push(clamped);
    }

    // N-linear interpolation among the 2^n surrounding integer-grid
    // points. `lo_i` is the floor index per dimension, `frac_i` is the
    // fractional offset toward the next grid point. ~keep
    let mut lo: Vec<usize> = Vec::with_capacity(n_in);
    let mut frac: Vec<f32> = Vec::with_capacity(n_in);
    for i in 0..n_in {
        let v = encoded_idx[i];
        let lo_i = (v.floor() as isize).max(0) as usize;
        let lo_i = lo_i.min(sizes[i] - 1);
        let f_i = if lo_i + 1 >= sizes[i] { 0.0 } else { v - lo_i as f32 };
        lo.push(lo_i);
        frac.push(f_i);
    }

    // Stride per dimension. Dimension 0 varies fastest: stride[0] = n_out,
    // stride[i] = stride[i-1] * sizes[i-1]. ~keep
    let mut strides: Vec<usize> = Vec::with_capacity(n_in);
    let mut acc = n_out;
    for size in &sizes {
        strides.push(acc);
        acc = acc.checked_mul(*size)?;
    }

    // Decode: per-output `[lo hi]` mapping the [0, 255] sample byte to
    // the function's output range. Defaults to `Range`. ~keep
    let decode_arr = dict.get("Decode").and_then(|o| o.as_array());

    let mut out = Vec::with_capacity(n_out);
    let combinations = 1usize << n_in;
    for j in 0..n_out {
        let (d_lo, d_hi) = if let Some(arr) = decode_arr {
            if arr.len() == 2 * n_out {
                (obj_to_f32(arr.get(2 * j)?)?, obj_to_f32(arr.get(2 * j + 1)?)?)
            } else {
                (
                    obj_to_f32(range_arr.get(2 * j)?)?,
                    obj_to_f32(range_arr.get(2 * j + 1)?)?,
                )
            }
        } else {
            (
                obj_to_f32(range_arr.get(2 * j)?)?,
                obj_to_f32(range_arr.get(2 * j + 1)?)?,
            )
        };
        let r_lo = obj_to_f32(range_arr.get(2 * j)?)?;
        let r_hi = obj_to_f32(range_arr.get(2 * j + 1)?)?;

        let mut accum = 0.0_f32;
        for c in 0..combinations {
            // For each combination of {lo, lo+1} across the n_in dims,
            // compute the offset into the packed stream and the
            // multi-linear weight (product of per-dim weights). ~keep
            let mut offset = j;
            let mut weight = 1.0_f32;
            for i in 0..n_in {
                let upper = (c >> i) & 1 == 1;
                let idx_i = if upper { (lo[i] + 1).min(sizes[i] - 1) } else { lo[i] };
                offset += idx_i * strides[i];
                let w_i = if upper { frac[i] } else { 1.0 - frac[i] };
                weight *= w_i;
            }
            let raw = bytes[offset] as f32;
            let decoded = d_lo + (raw / max_sample) * (d_hi - d_lo);
            accum += weight * decoded;
        }
        out.push(accum.clamp(r_lo, r_hi));
    }
    Some(out)
}

/// Project a DeviceN /BC alternate-space tuple into RGB per §8.6.5.
///
/// Supports `DeviceGray` / `DeviceRGB` / `DeviceCMYK` (Name forms and
/// short names), `[/CalGray <<dict>>]`, `[/CalRGB <<dict>>]`,
/// `[/Lab <<dict>>]`, and `[/ICCBased <stream>]` of any N. Cal* and
/// Lab use closed-form §8.6.5.2-4 projections; ICCBased delegates to
/// the linked CMM (lcms2 or qcms) — when no CMM is linked in we fall
/// back to the embedded `/Alternate` colour space recursively, per
/// §8.6.5.5.
fn project_bc_altspace_to_rgb(doc: &PdfDocument, alt_resolved: &Object, values: &[f32]) -> Option<(f32, f32, f32)> {
    project_bc_altspace_to_rgb_at(doc, alt_resolved, values, 0)
}

/// Deepest chain of ICCBased `/Alternate` spaces followed before giving up; a
/// profile whose alternate leads back to itself would otherwise recurse forever.
const MAX_ALTERNATE_DEPTH: u8 = 8;

fn project_bc_altspace_to_rgb_at(
    doc: &PdfDocument,
    alt_resolved: &Object,
    values: &[f32],
    depth: u8,
) -> Option<(f32, f32, f32)> {
    if depth > MAX_ALTERNATE_DEPTH {
        return None;
    }
    if let Some(name) = alt_resolved.as_name() {
        return match name {
            "DeviceCMYK" | "CMYK" if values.len() >= 4 => Some(cmyk_to_rgb(values[0], values[1], values[2], values[3])),
            "DeviceRGB" | "RGB" if values.len() >= 3 => Some((values[0], values[1], values[2])),
            "DeviceGray" | "G" if !values.is_empty() => {
                let v = values[0];
                Some((v, v, v))
            }
            _ => None,
        };
    }

    let arr = match alt_resolved {
        Object::Array(a) => a,
        _ => return None,
    };
    let family = arr.first().and_then(|o| o.as_name())?;
    match family {
        "DeviceCMYK" | "CMYK" if values.len() >= 4 => Some(cmyk_to_rgb(values[0], values[1], values[2], values[3])),
        "DeviceRGB" | "RGB" if values.len() >= 3 => Some((values[0], values[1], values[2])),
        "DeviceGray" | "G" if !values.is_empty() => {
            let v = values[0];
            Some((v, v, v))
        }
        "CalGray" => project_cal_gray_to_rgb(arr.get(1)?, values),
        "CalRGB" => project_cal_rgb_to_rgb(arr.get(1)?, values),
        "Lab" => project_lab_to_rgb(arr.get(1)?, values),
        "ICCBased" => {
            let stream_obj = arr.get(1)?;
            let stream_resolved = doc.resolve_object(stream_obj).ok()?;
            project_iccbased_to_rgb(doc, stream_obj.as_reference(), &stream_resolved, values, depth + 1)
        }
        _ => None,
    }
}

/// §8.6.5.2 CalGray → linear XYZ → sRGB. The /Gamma exponent applies
/// to the input value; the result is multiplied by /WhitePoint and
/// then converted to sRGB through the standard D65 sRGB transform.
fn project_cal_gray_to_rgb(dict_obj: &Object, values: &[f32]) -> Option<(f32, f32, f32)> {
    let dict = dict_obj.as_dict()?;
    let g = values.first().copied().unwrap_or(0.0).clamp(0.0, 1.0);
    let gamma = dict
        .get("Gamma")
        .and_then(|o| o.as_real().or_else(|| o.as_integer().map(|i| i as f64)))
        .unwrap_or(1.0) as f32;
    let wp = read_whitepoint(dict);

    // §8.6.5.2: A_g = a^gamma; X = X_w · A_g; Y = Y_w · A_g; Z = Z_w · A_g. ~keep
    let a_g = g.powf(gamma);
    let x = wp.0 * a_g;
    let y = wp.1 * a_g;
    let z = wp.2 * a_g;
    Some(xyz_to_srgb(x, y, z))
}

/// Parse a Cal* / Lab `/WhitePoint` entry, defaulting to D65
/// (0.9505, 1.0, 1.0890) per the standard sRGB / Cal* convention when
/// the entry is missing or malformed.
fn read_whitepoint(dict: &std::collections::HashMap<String, Object>) -> (f32, f32, f32) {
    let arr = match dict.get("WhitePoint").and_then(|o| o.as_array()) {
        Some(a) if a.len() == 3 => a,
        _ => return (0.9505, 1.0, 1.0890),
    };
    let xw = obj_to_f32(&arr[0]).unwrap_or(0.9505);
    let yw = obj_to_f32(&arr[1]).unwrap_or(1.0);
    let zw = obj_to_f32(&arr[2]).unwrap_or(1.0890);
    (xw, yw, zw)
}

/// §8.6.5.3 CalRGB → linear XYZ → sRGB. Per-channel /Gamma applied to
/// the per-channel input, then the /Matrix multiplies the gamma-applied
/// tuple into linear XYZ; XYZ → sRGB closes the chain.
fn project_cal_rgb_to_rgb(dict_obj: &Object, values: &[f32]) -> Option<(f32, f32, f32)> {
    let dict = dict_obj.as_dict()?;
    if values.len() < 3 {
        return None;
    }
    let a = values[0].clamp(0.0, 1.0);
    let b = values[1].clamp(0.0, 1.0);
    let c = values[2].clamp(0.0, 1.0);
    let (g_r, g_g, g_b) = match dict.get("Gamma").and_then(|o| o.as_array()) {
        Some(arr) if arr.len() == 3 => (
            obj_to_f32(&arr[0]).unwrap_or(1.0),
            obj_to_f32(&arr[1]).unwrap_or(1.0),
            obj_to_f32(&arr[2]).unwrap_or(1.0),
        ),
        _ => (1.0_f32, 1.0_f32, 1.0_f32),
    };
    let mat = match dict.get("Matrix").and_then(|o| o.as_array()) {
        Some(arr) if arr.len() == 9 => {
            let mut m = [0.0_f32; 9];
            for (i, slot) in m.iter_mut().enumerate() {
                *slot = obj_to_f32(&arr[i]).unwrap_or(0.0);
            }
            m
        }
        _ => [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0],
    };

    // §8.6.5.3: A = a^g_a, B = b^g_b, C = c^g_c; XYZ = Matrix · (A B C)^T.
    // The matrix is stored column-major per spec (Table 64): the first
    // three entries are the X column [X_a, Y_a, Z_a], the next three
    // are the Y column, the last three are the Z column. ~keep
    let a_p = a.powf(g_r);
    let b_p = b.powf(g_g);
    let c_p = c.powf(g_b);
    let x = mat[0] * a_p + mat[3] * b_p + mat[6] * c_p;
    let y = mat[1] * a_p + mat[4] * b_p + mat[7] * c_p;
    let z = mat[2] * a_p + mat[5] * b_p + mat[8] * c_p;
    Some(xyz_to_srgb(x, y, z))
}

/// §8.6.5.4 Lab → XYZ → sRGB via the standard CIELab inverse. The
/// dictionary's /WhitePoint sets the reference white; the function
/// `f^-1(t) = t^3 if t > 6/29, else 3·(6/29)^2·(t - 4/29)`.
pub(crate) fn project_lab_to_rgb(dict_obj: &Object, values: &[f32]) -> Option<(f32, f32, f32)> {
    let dict = dict_obj.as_dict()?;
    if values.len() < 3 {
        return None;
    }
    let l = values[0];
    let a = values[1];
    let b = values[2];

    let wp = read_whitepoint(dict);

    // §8.6.5.4: M = (L* + 16) / 116; L_X = M + a*/500; L_Z = M - b*/200. ~keep
    let m = (l + 16.0) / 116.0;
    let l_x = m + a / 500.0;
    let l_z = m - b / 200.0;

    fn inv_f(t: f32) -> f32 {
        let cutoff = 6.0_f32 / 29.0;
        if t > cutoff {
            t * t * t
        } else {
            3.0 * cutoff * cutoff * (t - 4.0 / 29.0)
        }
    }

    let x = wp.0 * inv_f(l_x);
    let y = wp.1 * inv_f(m);
    let z = wp.2 * inv_f(l_z);
    Some(xyz_to_srgb(x, y, z))
}

/// Linear XYZ → sRGB via the standard ITU-R BT.709 / sRGB primaries
/// matrix and the §IEC 61966-2-1 piecewise transfer function. Inputs
/// are CIE XYZ tristimulus values normalised so Y_white = 1.
pub(crate) fn xyz_to_srgb(x: f32, y: f32, z: f32) -> (f32, f32, f32) {
    // sRGB primaries matrix (D65 reference). The PDF Cal* /Lab specs
    // express XYZ tristimulus values; sRGB is the canonical output. ~keep
    let r = 3.2404542 * x - 1.5371385 * y - 0.4985314 * z;
    let g = -0.969_266 * x + 1.8760108 * y + 0.041_556 * z;
    let b = 0.0556434 * x - 0.2040259 * y + 1.0572252 * z;
    fn gamma_compress(u: f32) -> f32 {
        let u = u.clamp(0.0, 1.0);
        if u <= 0.0031308 {
            12.92 * u
        } else {
            1.055 * u.powf(1.0 / 2.4) - 0.055
        }
    }
    (gamma_compress(r), gamma_compress(g), gamma_compress(b))
}

/// §8.6.5.5 ICCBased projection. Under a linked CMM (lcms2 or qcms),
/// build a source-profile → sRGB transform and apply it. Without a
/// linked CMM, fall back to the embedded `/Alternate` space and
/// recurse. Without a /Alternate, fall back to the device family
/// inferred from the stream's /N (DeviceGray for N=1, DeviceRGB for
/// N=3, DeviceCMYK for N=4) per §8.6.5.5.
fn project_iccbased_to_rgb(
    doc: &PdfDocument,
    stream_ref: Option<ObjectRef>,
    stream_resolved: &Object,
    values: &[f32],
    depth: u8,
) -> Option<(f32, f32, f32)> {
    let dict = stream_resolved.as_dict()?;
    let n = dict.get("N").and_then(|o| o.as_integer()).unwrap_or(3);

    let build = || {
        let bytes = doc.decode_stream(stream_resolved).ok()?;
        let profile = crate::color::IccProfile::parse(bytes, n.clamp(0, 255) as u8)?;
        Some(crate::color::Transform::new_srgb_target(
            std::sync::Arc::new(profile),
            crate::color::RenderingIntent::default(),
        ))
    };
    let transform = match stream_ref {
        Some(reference) => doc.icc_projection_transform(reference, n, build),
        None => build().map(std::sync::Arc::new),
    };
    if let Some(transform) = transform
        && transform.has_cmm()
    {
        match n {
            4 if values.len() >= 4 => {
                let c_u8 = (values[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                let m_u8 = (values[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                let y_u8 = (values[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                let k_u8 = (values[3].clamp(0.0, 1.0) * 255.0).round() as u8;
                let rgb = transform.convert_cmyk_pixel(c_u8, m_u8, y_u8, k_u8);
                return Some((rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0));
            }
            3 if values.len() >= 3 => {
                let r_u8 = (values[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                let g_u8 = (values[1].clamp(0.0, 1.0) * 255.0).round() as u8;
                let b_u8 = (values[2].clamp(0.0, 1.0) * 255.0).round() as u8;
                let rgb = transform.convert_rgb_buffer(&[r_u8, g_u8, b_u8]);
                if rgb.len() >= 3 {
                    return Some((rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0));
                }
            }
            1 if !values.is_empty() => {
                let g_u8 = (values[0].clamp(0.0, 1.0) * 255.0).round() as u8;
                let rgb = transform.convert_gray_buffer(&[g_u8]);
                if rgb.len() >= 3 {
                    return Some((rgb[0] as f32 / 255.0, rgb[1] as f32 / 255.0, rgb[2] as f32 / 255.0));
                }
            }
            _ => {}
        }
    }

    // No CMM (or CMM declined the profile) — recurse into /Alternate. ~keep
    if let Some(alt_obj) = dict.get("Alternate") {
        let alt_resolved = doc.resolve_object(alt_obj).ok()?;
        return project_bc_altspace_to_rgb_at(doc, &alt_resolved, values, depth + 1);
    }
    // No /Alternate — synthesise the device family per /N (§8.6.5.5). ~keep
    match n {
        4 if values.len() >= 4 => Some(cmyk_to_rgb(values[0], values[1], values[2], values[3])),
        3 if values.len() >= 3 => Some((values[0], values[1], values[2])),
        1 if !values.is_empty() => Some((values[0], values[0], values[0])),
        _ => None,
    }
}

/// Returns `true` when the operator paints pixels into the pixmap.
///
/// Used by the knockout-group renderer to segment the operator stream
/// at element boundaries. Per ISO 32000-1:2008 §11.4.6.2 each "element"
/// in a knockout group is delimited by a paint operator and composites
/// independently against the group's initial backdrop.
pub(super) fn is_paint_operator(op: &Operator) -> bool {
    is_text_show_operator(op)
        || matches!(
            op,
            Operator::Fill
                | Operator::FillEvenOdd
                | Operator::Stroke
                | Operator::CloseStroke
                | Operator::FillStroke
                | Operator::FillStrokeEvenOdd
                | Operator::CloseFillStroke
                | Operator::CloseFillStrokeEvenOdd
                | Operator::PaintShading { .. }
                | Operator::Do { .. }
                | Operator::InlineImage { .. }
        )
}

/// The operators that show text. They are paint operators; a knockout pass charges the ones that
/// paint a side a second page-sized coverage raster. ~keep
fn is_text_show_operator(op: &Operator) -> bool {
    matches!(
        op,
        Operator::Tj { .. } | Operator::TJ { .. } | Operator::Quote { .. } | Operator::DoubleQuote { .. }
    )
}

/// Returns `true` when the resolved `(r, g, b, a)` matches the supplied
/// rgb triple and alpha within [`RGBA_MATCH_EPSILON`] on every channel.
///
/// Used by the resolution-pipeline helpers to detect no-op overrides:
/// for Device-family inputs the pipeline always produces an RGBA, but
/// the value is the same one the inline path would have read from
/// `gs.*_color_rgb` directly. Skipping the splice in that case keeps
/// the resolution path allocation-free for the common case where no
/// Separation/DeviceN colour space is in play.
fn rgba_matches(resolved: (f32, f32, f32, f32), rgb: (f32, f32, f32), alpha: f32) -> bool {
    let (r, g, b, a) = resolved;
    let (gr, gg, gb) = rgb;
    (r - gr).abs() <= RGBA_MATCH_EPSILON
        && (g - gg).abs() <= RGBA_MATCH_EPSILON
        && (b - gb).abs() <= RGBA_MATCH_EPSILON
        && (a - alpha).abs() <= RGBA_MATCH_EPSILON
}

/// Build a [`LogicalColor`] from the dispatcher's view of the active colour:
/// the fill colour space name, the raw components on the stack, and (when the
/// space is non-Device) the resolved space object from the resources map.
fn build_logical_color<'a>(
    space_name: &str,
    components: &[f32],
    resolved_space: Option<&'a Object>,
) -> LogicalColor<'a> {
    // Device families fold directly into `LogicalColor::Device` — the
    // resolver's spec-conformance for these is verified by colour-stage
    // unit tests; routing through the same Device path keeps the
    // pipeline's behaviour identical to the inline path for the
    // non-Separation cases.
    //
    // Component-count mismatch (e.g. `/ColorSpace /DeviceCMYK` with only
    // 1 component on the stack) falls through to the `_ =>` arm below,
    // which routes through the resolver's gray fallback. Output happens
    // to match the inline `parse_color_array` single-element-array
    // expansion `(g, g, g)` — both paths paint the gray value across
    // all three RGB channels. ~keep
    match space_name {
        "DeviceGray" | "G" if !components.is_empty() => LogicalColor::Device(DeviceColor::Gray(components[0])),
        "DeviceRGB" | "RGB" if components.len() >= 3 => {
            LogicalColor::Device(DeviceColor::Rgb(components[0], components[1], components[2]))
        }
        "DeviceCMYK" | "CMYK" if components.len() >= 4 => LogicalColor::Device(DeviceColor::Cmyk(
            components[0],
            components[1],
            components[2],
            components[3],
        )),
        _ => {
            // Non-device space: hand the resolver the space object so it
            // can dispatch on Separation / DeviceN / ICCBased / Indexed.
            // Fall back to `DeviceGray` as a logical-colour shape if the
            // resources map didn't carry an entry for this name — the
            // resolver's gray fallback then matches the inline path.
            //
            // Use a thread-local static name object to satisfy the
            // `'a` lifetime on the fallback arm without cloning. ~keep
            use std::sync::OnceLock;
            static GRAY_FALLBACK: OnceLock<Object> = OnceLock::new();
            let space =
                resolved_space.unwrap_or_else(|| GRAY_FALLBACK.get_or_init(|| Object::Name("DeviceGray".to_string())));
            LogicalColor::Spaced {
                space,
                components: components.iter().copied().collect(),
            }
        }
    }
}

/// Combine two transformations.
fn combine_transforms(base: Transform, ctm: &Matrix) -> Transform {
    base.pre_concat(Transform::from_row(ctm.a, ctm.b, ctm.c, ctm.d, ctm.e, ctm.f))
}

/// Parse a Type 3 font's `/FontMatrix` into a glyph-space → text-space
/// transform. Defaults to the Type 1 matrix `[0.001 0 0 0.001 0 0]` when the
/// entry is missing or malformed (ISO 32000-1 §9.6.5).
fn type3_font_matrix(font_dict: &HashMap<String, Object>) -> Transform {
    if let Some(arr) = font_dict.get("FontMatrix").and_then(|o| o.as_array()) {
        if arr.len() == 6 {
            let f = |i: usize| -> Option<f32> {
                arr[i]
                    .as_real()
                    .map(|r| r as f32)
                    .or_else(|| arr[i].as_integer().map(|v| v as f32))
            };
            if let (Some(a), Some(b), Some(c), Some(d), Some(e), Some(g)) = (f(0), f(1), f(2), f(3), f(4), f(5)) {
                if [a, b, c, d, e, g].iter().all(|v| v.is_finite()) {
                    return Transform::from_row(a, b, c, d, e, g);
                }
            }
        }
    }
    Transform::from_row(0.001, 0.0, 0.0, 0.001, 0.0, 0.0)
}

/// Decode a `/CharProcs` glyph stream. Resolves an indirect reference (with
/// encryption support) or decodes a direct stream. Returns `None` for a
/// non-stream object or on decode failure, so the caller skips the glyph.
fn decode_type3_charproc(doc: &PdfDocument, obj: &Object) -> Option<Vec<u8>> {
    if let Some(obj_ref) = obj.as_reference() {
        let resolved = doc.load_object_shared(obj_ref).ok()?;
        if matches!(*resolved, Object::Stream { .. }) {
            return doc.decode_stream_with_encryption(&resolved, obj_ref).ok();
        }
        return None;
    }
    if matches!(obj, Object::Stream { .. }) {
        return doc.decode_stream(obj).ok();
    }
    None
}

/// Inclusive tile-index range `[lo, hi]` (along one axis) whose cells
/// intersect the device interval `[region_lo, region_hi]`.
///
/// Tile `i` occupies device coordinates `[cell_min + i·step,
/// cell_min + i·step + cell_extent]`. Solving for the indices whose cell
/// interval overlaps the region gives the two bounds; `step` may be
/// negative (a flipped pattern matrix), so the candidates are ordered by
/// `min`/`max` rather than assuming a sign. The range is deliberately
/// over-inclusive by up to one tile on each side (the per-tile clip mask
/// discards any cell that falls entirely outside the fill path), which
/// keeps the arithmetic branch-free.
///
/// `step` must be non-zero — callers guard `|step| >= 0.5` device px
/// before calling — so this never divides by zero.
fn axis_tile_range(region_lo: f32, region_hi: f32, cell_min: f32, cell_extent: f32, step: f32) -> (i32, i32) {
    let a = (region_lo - cell_extent - cell_min) / step;
    let b = (region_hi - cell_min) / step;
    let lo = a.min(b).floor();
    let hi = a.max(b).ceil();
    // Clamp to i32 so an absurd (but guard-passing) region cannot overflow;
    // the caller additionally caps the total tile count. ~keep
    (lo.max(i32::MIN as f32) as i32, hi.min(i32::MAX as f32) as i32)
}

/// Build the image-space → user-space transform for a PDF image blit.
///
/// Per ISO 32000-1 §8.9.5, PDF images live in a unit square in the user
/// coordinate system; image rows are top-to-bottom (opposite of PDF's
/// bottom-to-top y axis). The pre-translate-by-1-in-y + pre-scale-by
/// `1/src_w, -1/src_h` flips the rows AND normalises the source-pixel
/// extent to the unit square, so the caller's `parent` CTM places the
/// image where the PDF demands.
///
/// Shared by `render_image` and `render_image_mask`.
fn image_unit_square_transform(parent: Transform, src_w: u32, src_h: u32) -> Transform {
    parent
        .pre_translate(0.0, 1.0)
        .pre_scale(1.0 / src_w as f32, -1.0 / src_h as f32)
}

/// The size `render_image` pre-resizes a `source` RGBA raster to before blitting it through
/// `image_transform`, or `None` when it blits the source directly: only an axis-aligned blit that
/// shrinks either axis below 0.9 is pre-resized. The image budget charges the same decision.
fn fast_resize_target(image_transform: Transform, (src_w, src_h): (u32, u32)) -> Option<(u32, u32)> {
    let axis_aligned_downscale = image_transform.kx.abs() <= 1e-4
        && image_transform.ky.abs() <= 1e-4
        && image_transform.sx > 0.0
        && image_transform.sy > 0.0
        && (image_transform.sx < 0.9 || image_transform.sy < 0.9);
    axis_aligned_downscale.then(|| {
        (
            ((image_transform.sx * src_w as f32).round() as u32).max(1),
            ((image_transform.sy * src_h as f32).round() as u32).max(1),
        )
    })
}

/// Draw a premultiplied RGBA `image` onto `pixmap` through `image_transform` (from
/// [`image_unit_square_transform`]) with `paint`, as the image budget admitted it.
fn blit_rgba(
    pixmap: &mut Pixmap,
    image: image::RgbaImage,
    image_transform: Transform,
    mut paint: PixmapPaint,
    clip_mask: Option<&tiny_skia::Mask>,
    blit: image_budget::Blit,
) {
    let (src_w, src_h) = image.dimensions();
    // Fast path: SIMD pre-resize when the transform is a pure scale+translate and
    // the image is being downscaled.  fast_image_resize (AVX2/SSE4.1/NEON) resizes
    // to exact output dimensions; we then blit the already-correct pixels at the
    // right position with a translate-only transform and Nearest quality (no second
    // resampling pass).  For rotated/sheared transforms or upscaling, fall through
    // to the tiny-skia bilinear/bicubic path (already selected by the helper above). ~keep
    let (blit_w, blit_h, blit_data, blit_transform) = match (fast_resize_target(image_transform, (src_w, src_h)), blit)
    {
        (Some((dst_w, dst_h)), image_budget::Blit::PreResize) => {
            if let Some(pixels) = resize_rgba(&image, src_w, src_h, dst_w, dst_h) {
                // SIMD pre-resize produced the exact output dimensions —
                // the subsequent blit is 1:1, so override to Nearest to
                // skip a second resampling pass. ~keep
                paint.quality = tiny_skia::FilterQuality::Nearest;
                let t = Transform::from_translate(image_transform.tx, image_transform.ty);
                (dst_w, dst_h, pixels, t)
            } else {
                // fast_image_resize failed; fall back to tiny_skia
                // resampling with the helper's chosen quality. ~keep
                (src_w, src_h, image.into_raw(), image_transform)
            }
        }
        // The budget refused the pre-resize's copies. tiny-skia samples without a resized copy;
        // its bicubic 4x4 kernel spans +-2 source pixels, the nearest it has to the pre-resize's
        // tent of +-1/scale (1.1 to 1.25 pixels over the 0.8 to 0.9 scales it is admitted at),
        // and measured closer to it than bilinear. ~keep
        (Some(_), image_budget::Blit::Direct) => {
            paint.quality = tiny_skia::FilterQuality::Bicubic;
            (src_w, src_h, image.into_raw(), image_transform)
        }
        (None, _) => (src_w, src_h, image.into_raw(), image_transform),
    };

    if let Some(img_pixmap) =
        tiny_skia::IntSize::from_wh(blit_w, blit_h).and_then(|size| Pixmap::from_vec(blit_data, size))
    {
        pixmap.draw_pixmap(0, 0, img_pixmap.as_ref(), &paint, blit_transform, clip_mask);
    }
}

/// The opaque gray (1 byte per pixel) or RGB (3) samples `to_rgba8` would widen `image`'s
/// `to_dynamic_image` into, borrowed without that copy, or `None` for every other image. It mirrors
/// `PdfImage::to_dynamic_image`: a 1-bit DeviceGray image takes its own unpacking path, CMYK and
/// Separation and DeviceN tints are converted, and a buffer longer than the image is cut, so each of
/// those is left to it.
fn native_samples(image: &crate::extractors::images::PdfImage) -> Option<(&[u8], u8)> {
    use crate::extractors::images::{ColorSpace, ImageData, PixelFormat};

    let ImageData::Raw { pixels, format } = image.data() else {
        return None;
    };
    if image.bits_per_component() == 1 && *image.color_space() == ColorSpace::DeviceGray || image.paints_through_tints()
    {
        return None;
    }
    let components = match format {
        PixelFormat::Grayscale => 1,
        PixelFormat::RGB => 3,
        PixelFormat::CMYK => return None,
    };
    let expected = (image.width() as usize)
        .checked_mul(image.height() as usize)?
        .checked_mul(usize::from(components))?;
    (pixels.len() == expected).then_some((pixels.as_slice(), components))
}

/// The opaque gray or RGB samples of a decoded `image`, as [`native_samples`] for a raster.
fn native_decoded_samples(image: &image::DynamicImage) -> Option<(&[u8], u8)> {
    match image {
        image::DynamicImage::ImageLuma8(gray) => Some((gray.as_raw().as_slice(), 1)),
        image::DynamicImage::ImageRgb8(rgb) => Some((rgb.as_raw().as_slice(), 3)),
        _ => None,
    }
}

/// Resize opaque `samples` of `components` bytes per pixel and `source` size to the size
/// [`blit_rgba`] would pre-resize their RGBA widening to, in their own pixel format. `None` when
/// that blit would not pre-resize, when the target is larger than the source on either axis, or
/// when the resize fails; the caller then takes the RGBA path. The resized samples, widened by
/// [`blit_native_resized`], are byte-identical to `blit_rgba`'s pre-resized RGBA (see
/// `raster_budget::resize_samples`).
fn native_downscale(
    samples: &[u8],
    components: u8,
    source: (u32, u32),
    image_transform: Transform,
) -> Option<((u32, u32), Vec<u8>)> {
    let target = fast_resize_target(image_transform, source)?;
    if target.0 > source.0 || target.1 > source.1 {
        return None;
    }
    raster_budget::resize_samples(samples, source, target, components).map(|resized| (target, resized))
}

/// Widen samples from [`native_downscale`] to opaque RGBA and copy them 1:1 onto `pixmap` as
/// [`blit_rgba`] draws its pre-resized raster. Opaque RGBA is already premultiplied.
fn blit_native_resized(
    pixmap: &mut Pixmap,
    ((width, height), resized): ((u32, u32), Vec<u8>),
    components: u8,
    image_transform: Transform,
    mut paint: PixmapPaint,
    clip_mask: Option<&tiny_skia::Mask>,
) {
    paint.quality = tiny_skia::FilterQuality::Nearest;
    let translate = Transform::from_translate(image_transform.tx, image_transform.ty);
    if opaque_blit::blit_opaque_translated(
        pixmap,
        (&resized, components),
        (width, height),
        &paint,
        translate,
        clip_mask,
    ) {
        return;
    }
    let rgba = widen_native(resized, components);
    if let Some(img_pixmap) = tiny_skia::IntSize::from_wh(width, height).and_then(|size| Pixmap::from_vec(rgba, size)) {
        pixmap.draw_pixmap(0, 0, img_pixmap.as_ref(), &paint, translate, clip_mask);
    }
}

/// Widen gray or RGB `samples` of `components` bytes per pixel, in place, to the opaque RGBA
/// `image::DynamicImage::to_rgba8` makes of them.
fn widen_native(mut samples: Vec<u8>, components: u8) -> Vec<u8> {
    let rgba_len = samples.len() / usize::from(components) * 4;
    // `resize` alone grows by doubling, which leaves an RGB raster with 6 bytes per pixel. ~keep
    samples.reserve_exact(rgba_len - samples.len());
    samples.resize(rgba_len, 0);
    image_budget::widen_to_rgba(&mut samples, usize::from(components));
    samples
}

/// The clip a current path made of a single `m` describes. ISO 32000-1 8.5.3.3.1: a
/// single-point open subpath produces no output, so intersecting the clip with it
/// leaves nothing. `PathBuilder::finish` rejects a lone move-to, which would read as
/// "no clip" and leave the previous, larger clip in force. Only that case is
/// converted: `finish` also fails on a non-finite bound, where an arithmetic limit
/// rather than the file failed and the clip must not paint less than asked. ~keep
fn degenerate_clip_path(builder: &PathBuilder) -> Option<tiny_skia::Path> {
    if builder.len() != 1 {
        return None;
    }
    let p = builder.last_point()?;
    let mut pb = PathBuilder::new();
    pb.move_to(p.x, p.y);
    pb.line_to(p.x, p.y);
    pb.finish()
}

/// The most memory the widened RGBA rasters of one page's masked images may take together.
const MAX_MASKED_IMAGE_BYTES: u64 = crate::limits::DEFAULT_MAX_BYTES as u64;

/// What one widening to a mask may take: the device size the image spans, the bytes its raster
/// may hold, and whether the page's own cap is the tighter limit. ~keep
#[derive(Clone, Copy, Debug)]
struct MaskRoom {
    footprint: (u32, u32),
    max_bytes: u64,
    page_bound: bool,
}

/// The device pixels an image spans on each axis, given the extents it paints over. An axis is at
/// least 1 and at most the canvas's longer side; a length that is not finite takes that clamp. ~keep
fn painted_footprint(painted: (f32, f32), canvas: (u32, u32)) -> (u32, u32) {
    let longest = u64::from(canvas.0.max(canvas.1).max(1));
    let axis = |length: f32| {
        if length.is_finite() {
            (length.ceil() as u64).clamp(1, longest) as u32
        } else {
            longest as u32
        }
    };
    (axis(painted.0), axis(painted.1))
}

/// The mask samples `[start, end)` that each of `cells` output cells covers along an axis of
/// `samples`. A cell covers at least one sample. Both counts are above zero, so `start` is below
/// `samples` and `end` is at most `samples` without a clamp: `cell < cells`. ~keep
fn axis_ranges(cells: u32, samples: u32) -> Vec<(u32, u32)> {
    (0..cells)
        .map(|cell| {
            let start = (u64::from(cell) * u64::from(samples) / u64::from(cells)) as u32;
            let end = ((u64::from(cell) + 1) * u64::from(samples) / u64::from(cells)) as u32;
            (start, end.max(start + 1))
        })
        .collect()
}

/// Scale the alpha of each pixel by the mean mask sample its cell covers (0 to 255). `sum_rows`
/// fills one total per column for the mask rows `[start, end)`; a run of pixel rows over the same
/// mask rows shares one call. ~keep
fn fold_cell_means(
    rgba_image: &mut image::RgbaImage,
    (mw, mh): (u32, u32),
    mut sum_rows: impl FnMut((u32, u32), &[(u32, u32)], &mut [u128]),
) {
    let (iw, ih) = rgba_image.dimensions();
    let columns = axis_ranges(iw, mw);
    let mut sums = vec![0u128; iw as usize];
    let mut summed = None;
    for (y, rows) in axis_ranges(ih, mh).into_iter().enumerate() {
        if summed != Some(rows) {
            sums.fill(0);
            sum_rows(rows, &columns, &mut sums);
            summed = Some(rows);
        }
        let row_count = u128::from(rows.1 - rows.0);
        for (x, (&(first, end), &sum)) in columns.iter().zip(&sums).enumerate() {
            let count = row_count * u128::from(end - first);
            let alpha = if count <= 1 << 48 {
                (sum as u64 + count as u64 / 2) / count as u64
            } else {
                ((sum + count / 2) / count) as u64
            };
            let pixel = rgba_image.get_pixel_mut(x as u32, y as u32);
            pixel[3] = ((u64::from(pixel[3]) * alpha) / 255) as u8;
        }
    }
}

/// Fold a /Mask or /SMask sample plane into the alpha channel. A mask maps onto the unit square
/// on its own, independent of the image samples (ISO 32000-1 8.9.6.3, 11.6.5.2): an image that
/// spans more device pixels than it has samples is first widened toward the mask's size (see
/// [`widen_to_mask`]), then each cell takes the mean of the mask samples it covers. A mask with
/// fewer samples stretches over the image. A zero-dimension mask carries no sample to test, so it
/// is refused and the image is left untouched. `stencil` flips the polarity for an ImageMask.
/// Returns whether the mask was applied. ~keep
#[must_use]
fn fold_mask_into_alpha(
    rgba_image: &mut image::RgbaImage,
    mask_gray: &image::GrayImage,
    stencil: bool,
    room: MaskRoom,
) -> bool {
    let (mw, mh) = (mask_gray.width(), mask_gray.height());
    if mw == 0 || mh == 0 {
        return false;
    }
    if rgba_image.width() == 0 || rgba_image.height() == 0 {
        return true;
    }
    widen_to_mask(rgba_image, (mw, mh), room);
    let samples = mask_gray.as_raw();
    fold_cell_means(rgba_image, (mw, mh), |(first, end), columns, sums| {
        for row in first..end {
            let row_samples = &samples[row as usize * mw as usize..][..mw as usize];
            for (sum, &(left, right)) in sums.iter_mut().zip(columns) {
                let cell: u64 = row_samples[left as usize..right as usize]
                    .iter()
                    .map(|&sample| u64::from(sample))
                    .sum();
                *sum += u128::from(if stencil {
                    255 * u64::from(right - left) - cell
                } else {
                    cell
                });
            }
        }
    });
    true
}

/// Fold the packed 1-bit samples of a stencil /Mask (MSB first, rows padded to a byte) into the
/// alpha channel like [`fold_mask_into_alpha`]. Default /Decode maps sample 0 to paint;
/// `inverted_decode` ([1 0]) reverses that. A sample that `bits` does not hold paints. ~keep
fn fold_bilevel_stencil_into_alpha(
    rgba_image: &mut image::RgbaImage,
    bits: &[u8],
    (mw, mh): (u32, u32),
    inverted_decode: bool,
    room: MaskRoom,
) {
    if mw == 0 || mh == 0 || rgba_image.width() == 0 || rgba_image.height() == 0 {
        return;
    }
    widen_to_mask(rgba_image, (mw, mh), room);
    let row_bytes = u64::from(mw).div_ceil(8);
    let len = bits.len() as u64;
    let backed_rows = len.div_ceil(row_bytes);
    fold_cell_means(rgba_image, (mw, mh), |(first, end), columns, sums| {
        let unbacked_rows = u64::from(end) - u64::from(first).max(backed_rows).min(u64::from(end));
        for (sum, &(left, right)) in sums.iter_mut().zip(columns) {
            *sum = u128::from(unbacked_rows) * u128::from(right - left) * 255;
        }
        for row in u64::from(first)..u64::from(end).min(backed_rows) {
            let start = row * row_bytes;
            let backed_columns = ((len - start) * 8).min(u64::from(mw));
            for (sum, &(left, right)) in sums.iter_mut().zip(columns) {
                let backed_end = u64::from(right).min(backed_columns).max(u64::from(left));
                let mut painted = u64::from(right) - backed_end;
                for column in u64::from(left)..backed_end {
                    let byte = bits[(start + column / 8) as usize];
                    painted += u64::from(((byte >> (7 - column % 8)) & 1 == 1) == inverted_decode);
                }
                *sum += u128::from(painted) * 255;
            }
        }
    });
}

/// Fold the opacity plane of a `/SMaskInData` image into the alpha channel. `plane` is the
/// plane's size, which is the image's own; `rgba_image` can be larger once a mask widened it, and
/// each of its pixels then reads the plane at the same relative position. A premultiplied plane
/// also scales the colour by the alpha the pixel already held. A plane with a zero side, or with
/// a length other than its size, carries no sample for a pixel: it is refused and the image is
/// left untouched. Returns whether the plane was applied. ~keep
#[must_use]
fn fold_opacity_into_alpha(
    rgba_image: &mut image::RgbaImage,
    opacity: &[u8],
    (pw, ph): (u32, u32),
    premultiplied: bool,
) -> bool {
    let (iw, ih) = rgba_image.dimensions();
    if pw == 0 || ph == 0 || opacity.len() as u64 != u64::from(pw) * u64::from(ph) {
        return false;
    }
    for (x, y, pixel) in rgba_image.enumerate_pixels_mut() {
        let px = (u64::from(x) * u64::from(pw) / u64::from(iw)) as usize;
        let py = (u64::from(y) * u64::from(ph) / u64::from(ih)) as usize;
        let alpha = u32::from(opacity[py * pw as usize + px]);
        if premultiplied {
            let prior_alpha = u32::from(pixel[3]);
            for component in &mut pixel.0[..3] {
                *component = ((u32::from(*component) * prior_alpha) / 255) as u8;
            }
        }
        pixel[3] = ((u32::from(pixel[3]) * alpha) / 255) as u8;
    }
    true
}

/// The size an image of `image` pixels takes under a mask of `mask` samples: the mask's size on
/// an axis, held to the `footprint` the image spans, and never below the image's own size. ~keep
fn widen_target(image: (u32, u32), mask: (u32, u32), footprint: (u32, u32)) -> (u32, u32) {
    (
        image.0.max(mask.0.min(footprint.0)),
        image.1.max(mask.1.min(footprint.1)),
    )
}

/// Replace `image` by its nearest-neighbour enlargement to [`widen_target`], or to the largest
/// size that fits `room.max_bytes` when that is too big. An axis on which the mask has fewer
/// samples keeps the image's size. The size scales down in the shape of the mask; an axis never
/// shrinks below the image's own size, and the other axis then takes the room that frees. A size
/// other than the image's own is at most `room.max_bytes`. ~keep
fn widen_to_mask(image: &mut image::RgbaImage, mask: (u32, u32), room: MaskRoom) {
    let max_bytes = room.max_bytes;
    let (iw, ih) = image.dimensions();
    let target = widen_target((iw, ih), mask, room.footprint);
    if target == (iw, ih) {
        return;
    }
    // Two `u32` sides and four channels reach 2^66 bytes, so the count is held in `u128`.
    let bytes = |(w, h): (u32, u32)| u128::from(w) * u128::from(h) * 4;
    let max = u128::from(max_bytes);
    let (mut tw, mut th) = target;
    if bytes((tw, th)) > max {
        let shrink = (max as f64 / bytes((tw, th)) as f64).sqrt();
        tw = (f64::from(tw) * shrink) as u32;
        th = (f64::from(th) * shrink) as u32;
        let cells = max / 4;
        if th < ih {
            th = ih;
            tw = (cells / u128::from(th.max(1))).min(u128::from(target.0)) as u32;
        } else if tw < iw {
            tw = iw;
            th = (cells / u128::from(tw.max(1))).min(u128::from(target.1)) as u32;
        }
        tw = tw.max(iw);
        th = th.max(ih);
        let outcome = if (tw, th) == (iw, ih) {
            "keeps its size"
        } else {
            "grows only"
        };
        crate::diagnostics::diag_warn!(
            "Masked image {outcome} to {tw}x{th} instead of its mask's {}x{}: the raster would exceed {max_bytes} bytes",
            mask.0,
            mask.1,
        );
    }
    if (tw, th) == (iw, ih) {
        return;
    }
    let columns: Vec<u32> = (0..tw)
        .map(|x| (u64::from(x) * u64::from(iw) / u64::from(tw)) as u32)
        .collect();
    let mut widened = image::RgbaImage::new(tw, th);
    for y in 0..th {
        let source_row = (u64::from(y) * u64::from(ih) / u64::from(th)) as u32;
        for (x, &source_column) in columns.iter().enumerate() {
            widened.put_pixel(x as u32, y, *image.get_pixel(source_column, source_row));
        }
    }
    *image = widened;
}

/// Build the `PixmapPaint` used to blit an already-flipped image into
/// the page pixmap.
///
/// `image_transform` must already be the output of
/// [`image_unit_square_transform`] (or the SIMD fast path's
/// translate-only equivalent); the helper reads its scale to pick
/// Bicubic when the blit is an upscale or 1:1 and Bilinear when it is a
/// downscale — the same heuristic both `render_image` and
/// `render_image_mask` used independently before this consolidation.
/// `opacity` is the source's alpha (the std-image path passes
/// `gs.fill_alpha`; the ImageMask path bakes alpha into the stencil
/// pixels and passes `1.0`). `blend_mode_pdf` is the PDF blend-mode
/// name from `gs.blend_mode`.
///
/// Shared by `render_image` and `render_image_mask`.
fn pixmap_paint_for_image_blit(image_transform: Transform, opacity: f32, blend_mode_pdf: &str) -> PixmapPaint {
    let mut paint = PixmapPaint::default();
    paint.opacity = opacity;
    paint.blend_mode = crate::rendering::pdf_blend_mode_to_skia(blend_mode_pdf);
    let (xs, ys) = image_transform.get_scale();
    paint.quality = if xs >= 1.0 || ys >= 1.0 {
        tiny_skia::FilterQuality::Bicubic
    } else {
        tiny_skia::FilterQuality::Bilinear
    };
    paint
}

/// Convert DeviceCMYK (0.0-1.0) to DeviceRGB (0.0-1.0) using the PROCESS-INK
/// conversion (`crate::color::cmyk_to_rgb`, tetralinear over the 16 measured ink
/// corners), NOT the naive additive-clamp `R = 1 - min(1, C+K)`. This unifies
/// the renderer's DeviceCMYK display with the text/extraction and image paths so
/// the same CMYK value resolves to the same RGB everywhere (100% K is `#231F20`,
/// 100% cyan `#00ADEF`). The RGB->CMYK sidecar inverse is
/// `crate::color::rgb_to_cmyk`, which keeps the overprint round-trip consistent
/// within the process gamut. A real ICC/OutputIntent CMM still takes precedence
/// when a profile is available.
/// Colour of `components` interpreted in `space` (the base of a `[/Pattern base]`
/// array). `None` when the space is unrecognised or the operand count does not
/// match it, so the caller keeps its fallback instead of painting a guess.
fn components_to_rgb_in_space(space: &Object, components: &[f32], doc: &PdfDocument) -> Option<(f32, f32, f32)> {
    let n_to_rgb = |n: usize| -> Option<(f32, f32, f32)> {
        match (n, components.len()) {
            (1, 1) => Some((components[0], components[0], components[0])),
            (3, 3) => Some((components[0], components[1], components[2])),
            (4, 4) => Some(cmyk_to_rgb(components[0], components[1], components[2], components[3])),
            _ => None,
        }
    };
    match space {
        Object::Name(n) => match n.as_str() {
            "DeviceGray" | "G" | "CalGray" => n_to_rgb(1),
            "DeviceRGB" | "RGB" | "CalRGB" | "Lab" => n_to_rgb(3),
            "DeviceCMYK" | "CMYK" => n_to_rgb(4),
            _ => None,
        },
        Object::Array(a) => {
            let tag = a.first().and_then(|o| o.as_name())?;
            // The operand count gates the conversion; the calibration or
            // profile then decides the colour, with the device-style reading
            // as the fallback when that cannot be applied.
            let converted = |n: usize, resolved: &Object| -> Option<(f32, f32, f32)> {
                if components.len() != n {
                    return None;
                }
                project_bc_altspace_to_rgb(doc, resolved, components).or_else(|| n_to_rgb(n))
            };
            match tag {
                "CalGray" | "CalRGB" | "Lab" => {
                    let dict = doc.resolve_object(a.get(1)?).ok()?;
                    let resolved = Object::Array(vec![a[0].clone(), dict]);
                    converted(if tag == "CalGray" { 1 } else { 3 }, &resolved)
                }
                "ICCBased" => {
                    let stream = doc.resolve_object(a.get(1)?).ok()?;
                    let n = stream.as_dict().and_then(|d| d.get("N")).and_then(|o| o.as_integer())? as usize;
                    converted(n, space)
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn cmyk_to_rgb(c: f32, m: f32, y: f32, k: f32) -> (f32, f32, f32) {
    crate::color::cmyk_to_rgb(c, m, y, k)
}

/// Parse a colour-key `/Mask` array (ISO 32000-1 §8.9.6.4) into per-component
/// `(min, max)` sample ranges. The array is `[min1 max1 min2 max2 ...]` with one
/// pair per colour component, in the image's pre-Decode component space.
///
/// Returns `None` for any malformed array — wrong length for `ncomp`, a
/// non-integer entry, a negative bound, or `min > max` — so the caller can fall
/// back to no masking rather than guess.
fn parse_color_key_mask(arr: &[Object], ncomp: usize) -> Option<Vec<(u32, u32)>> {
    if ncomp == 0 || arr.len() != ncomp * 2 {
        return None;
    }
    let mut ranges = Vec::with_capacity(ncomp);
    for pair in arr.as_chunks::<2>().0 {
        let lo = pair[0].as_integer()?;
        let hi = pair[1].as_integer()?;
        if lo < 0 || hi < 0 || lo > hi {
            return None;
        }
        ranges.push((lo as u32, hi as u32));
    }
    Some(ranges)
}

/// Returns `true` when a pixel's raw component samples all fall within their
/// corresponding colour-key `(min, max)` ranges, meaning the pixel must be made
/// fully transparent (ISO 32000-1 §8.9.6.4). Returns `false` on any length
/// mismatch so a bad range set never masks.
fn color_key_pixel_masked(components: &[u8], ranges: &[(u32, u32)]) -> bool {
    if components.is_empty() || components.len() != ranges.len() {
        return false;
    }
    components
        .iter()
        .zip(ranges.iter())
        .all(|(&c, &(lo, hi))| (c as u32) >= lo && (c as u32) <= hi)
}

/// Convert a straight-alpha RGBA image to the premultiplied form a tiny_skia pixmap holds.
fn premultiply_rgba(rgba: &mut image::RgbaImage) {
    for pixel in rgba.pixels_mut().filter(|pixel| pixel[3] != u8::MAX) {
        let [r, g, b, a] = pixel.0;
        let premultiplied = tiny_skia::ColorU8::from_rgba(r, g, b, a).premultiply();
        pixel.0 = [premultiplied.red(), premultiplied.green(), premultiplied.blue(), a];
    }
}

/// Apply a colour-key `/Mask` to an already-decoded RGBA image by zeroing the
/// alpha of every source pixel whose raw component samples all fall within the
/// mask ranges.
///
/// Colour-key masking is defined against the raw pre-Decode samples. Those are
/// the raw samples the extractor kept when it moved the stored samples out of
/// that space, or else an 8-bit `ImageData::Raw` buffer whose per-pixel byte
/// count matches `ranges.len()`. For anything else (JPEG, 16-bit depths) the
/// ranges cannot be mapped onto the decoded pixels, so masking is skipped
/// rather than applied incorrectly.
fn apply_color_key_mask(
    image: &crate::extractors::images::PdfImage,
    dynamic: &image::DynamicImage,
    ranges: &[(u32, u32)],
    rgba: &mut image::RgbaImage,
) {
    use crate::extractors::images::ImageData;

    let ncomp = ranges.len();
    let w = rgba.width() as usize;
    let h = rgba.height() as usize;
    let (pixels, stride) = if let Some(samples) = image.color_key_samples() {
        if samples.len() != image.width() as usize * image.height() as usize * ncomp {
            crate::diagnostics::diag_warn!(
                "color-key /Mask: {ncomp} ranges do not fit the image's raw samples, skipping"
            );
            return;
        }
        (samples, ncomp)
    } else {
        let ImageData::Raw { pixels, format } = image.data() else {
            crate::diagnostics::diag_warn!("color-key /Mask: non-raw (e.g. JPEG) image, skipping");
            return;
        };
        if image.bits_per_component() != 8 || format.bytes_per_pixel() != ncomp {
            crate::diagnostics::diag_warn!(
                "color-key /Mask: unsupported layout (bpc={}, bpp={}, ncomp={}), skipping",
                image.bits_per_component(),
                format.bytes_per_pixel(),
                ncomp
            );
            return;
        }
        if !pixels.is_empty() {
            (pixels.as_slice(), ncomp)
        } else {
            // The page renderer moved the raw buffer into `dynamic`; gray or RGB samples that were
            // moved unchanged (or a gray raster widened to Rgb8) still answer the same mask test.
            match dynamic {
                image::DynamicImage::ImageLuma8(img) if ncomp == 1 => (img.as_raw().as_slice(), 1),
                image::DynamicImage::ImageRgb8(img) if ncomp == 3 => (img.as_raw().as_slice(), 3),
                image::DynamicImage::ImageRgb8(img) if ncomp == 1 => (img.as_raw().as_slice(), 3),
                _ => {
                    crate::diagnostics::diag_warn!(
                        "color-key /Mask: moved raster does not carry raw samples, skipping"
                    );
                    return;
                }
            }
        }
    };
    if pixels.len() < w * h * stride {
        crate::diagnostics::diag_warn!("color-key /Mask: sample buffer too small, skipping");
        return;
    }
    for y in 0..h {
        for x in 0..w {
            let base = (y * w + x) * stride;
            if color_key_pixel_masked(&pixels[base..base + ncomp], ranges) {
                rgba.get_pixel_mut(x as u32, y as u32)[3] = 0;
            }
        }
    }
}

/// Apply a colour-key `/Mask` to an `/Indexed` image's raw index plane (one
/// byte per pixel -- ISO 32000-1 §8.9.6.4 gives an Indexed colour space
/// exactly one component), zeroing alpha for every pixel whose index falls in
/// the masked range. Reads the index the extractor kept alongside the
/// palette-expanded RGB `apply_color_key_mask` reads, because the mask's
/// range is stated in index space, not in that RGB. (GH#1899)
fn apply_color_key_mask_to_indices(indices: &[u8], ranges: &[(u32, u32)], rgba: &mut image::RgbaImage) {
    let w = rgba.width() as usize;
    let h = rgba.height() as usize;
    if indices.len() < w * h {
        crate::diagnostics::diag_warn!("color-key /Mask: index buffer too small, skipping");
        return;
    }
    for y in 0..h {
        for x in 0..w {
            let idx = indices[y * w + x];
            if color_key_pixel_masked(std::slice::from_ref(&idx), ranges) {
                rgba.get_pixel_mut(x as u32, y as u32)[3] = 0;
            }
        }
    }
}

// Test-only, per-thread counter that records how many `apply_pending_clip` calls actually
// materialized a clip (i.e. did real rasterization work). It belongs to the test thread alone:
// other tests render clipped pages in parallel and would otherwise add to it. ~keep
#[cfg(test)]
thread_local! {
    static APC_MATERIALIZED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn reset_apc_materialized() {
    APC_MATERIALIZED.with(|count| count.set(0));
}

#[cfg(test)]
pub(crate) fn apc_materialized() -> u64 {
    APC_MATERIALIZED.with(std::cell::Cell::get)
}

/// ISO 32000-1 §11.7.4.3 / Table 149 source colour space classes.
///
/// The CompatibleOverprint blend function `B(c_b, c_s)` selects between
/// source replace (`c_s`) and backdrop preserve (`c_b`) per-channel
/// based on (a) which source CS class the paint operator uses and (b)
/// whether OPM=1's zero-source-preserve rule applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceCsClass {
    /// `DeviceCMYK` specified directly via `k` / `K` / `sc` / `scn` on
    /// a `/DeviceCMYK` colour space. This is Table 149 row 1 — the only
    /// class for which the OPM=1 zero-source-preserve rule applies. The
    /// process colour components (C, M, Y, K) of the group colour space
    /// receive `B = c_s` under OPM=0 and `B = (c_s if c_s≠0 else c_b)`
    /// under OPM=1.
    DeviceCmykDirect,
    /// Any other process colour space — `DeviceGray`, `DeviceRGB`,
    /// `CalGray`, `CalRGB`, `ICCBased` of any N, or `DeviceCMYK`
    /// not-directly-specified (e.g. a sampled image's pixel colours).
    /// Table 149 row 2: all process colour components of the group CS
    /// get `B = c_s` regardless of OPM. The OPM=1 zero-source-preserve
    /// rule does not apply (§11.7.4.5: "Nonzero overprint mode shall
    /// apply only to painting operations that use the current colour
    /// in the graphics state when the current colour space is
    /// DeviceCMYK").
    OtherProcess,
    /// A Separation or DeviceN naming process plates writes the named plates only.
    NamedProcess(ProcessPlates),
    /// Spot Separation or non-process DeviceN. Table 149 row 3: process
    /// colour components preserve backdrop (`B = c_b`); the named-spot
    /// lanes carry `c_s`; unnamed spot lanes preserve backdrop. The
    /// process-side override is the dispositive difference from the
    /// process-CS classes — a Separation paint must NOT mark process
    /// plates even when its alternate colour space rasterised an RGB
    /// approximation into the composite buffer.
    SeparationOrDeviceN,
}

/// One of the four DeviceCMYK process channels. Used by
/// [`compose_overprint_channel`] to identify which channel index of the
/// `Source` CMYK quadruple a per-channel call concerns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProcessChannel {
    C,
    M,
    Y,
    K,
}

/// Which of the C, M, Y and K plates a Separation or DeviceN colour space names, by
/// [`ProcessChannel`] index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ProcessPlates([bool; 4]);

/// The process plates a Separation or DeviceN colour space names, with the tint `components`
/// gives each (§8.6.6.4): a colorant Cyan, Magenta, Yellow or Black names its plate and the
/// Separation colorant /All names all four. `None` for any other space or when no process plate
/// is named.
fn named_process_plates(space: &Object, components: &[f32], doc: &PdfDocument) -> Option<(ProcessPlates, [f32; 4])> {
    let array = space.as_array()?;
    let deref = |object: &Object| doc.resolve_object(object).unwrap_or_else(|_| object.clone());
    let colorants = match array.first()?.as_name()? {
        "Separation" => vec![deref(array.get(1)?)],
        "DeviceN" => deref(array.get(1)?).as_array()?.clone(),
        _ => return None,
    };
    let mut named = ProcessPlates::default();
    let mut tints = [0.0_f32; 4];
    for (index, colorant) in colorants.iter().enumerate() {
        let channels: &[ProcessChannel] = match colorant.as_name() {
            Some("Cyan") => &[ProcessChannel::C],
            Some("Magenta") => &[ProcessChannel::M],
            Some("Yellow") => &[ProcessChannel::Y],
            Some("Black") => &[ProcessChannel::K],
            Some("All") if colorants.len() == 1 => &[
                ProcessChannel::C,
                ProcessChannel::M,
                ProcessChannel::Y,
                ProcessChannel::K,
            ],
            _ => continue,
        };
        let tint = components.get(index).copied().unwrap_or(0.0).clamp(0.0, 1.0);
        for &channel in channels {
            named.0[channel as usize] = true;
            tints[channel as usize] = tint;
        }
    }
    (named != ProcessPlates::default()).then_some((named, tints))
}

/// Resolved source colour for the §11.7.4.3 CompatibleOverprint path.
///
/// The CMYK quadruple is the source colour expressed in DeviceCMYK
/// regardless of the original colour space — for DeviceGray it is
/// `(0, 0, 0, 1-g)`, for DeviceRGB it is the §10.3.5 additive-clamp
/// inverse, and for Separation/DeviceN it is the alternate-space
/// evaluation (or `(0, 0, 0, 0)` when the alternate path produces
/// nothing — in that case the process-lane preserve rule does the work).
#[derive(Debug, Clone, Copy)]
struct OverprintSource {
    class: SourceCsClass,
    cmyk: (f32, f32, f32, f32),
}

/// Determine the §11.7.4.3 source colour for an overprint paint.
///
/// Returns `None` when no `B(c_b, c_s)` would fire — the caller should
/// skip the per-channel pass.
///
/// The dispatch reads `gs.fill_color_space` / `gs.stroke_color_space`
/// to classify the source. For DeviceCMYK direct we also require
/// `fill_color_cmyk` / `stroke_color_cmyk` populated; if it is missing
/// (e.g. a stale state where the colour space name is "DeviceCMYK" but
/// the components vector is empty) we degrade gracefully to
/// `OtherProcess` so the source CMYK is recovered from the RGB
/// fallback below.
fn source_for_overprint(gs: &GraphicsState, fill_side: bool) -> Option<OverprintSource> {
    let (space_name, color_cmyk, color_rgb, components, spot_inks) = if fill_side {
        (
            gs.fill_color_space.as_str(),
            gs.fill_color_cmyk,
            gs.fill_color_rgb,
            &gs.fill_color_components,
            &gs.fill_spot_inks,
        )
    } else {
        (
            gs.stroke_color_space.as_str(),
            gs.stroke_color_cmyk,
            gs.stroke_color_rgb,
            &gs.stroke_color_components,
            &gs.stroke_spot_inks,
        )
    };
    let overprint_active = if fill_side {
        gs.fill_overprint
    } else {
        gs.stroke_overprint
    };
    if !overprint_active {
        return None;
    }

    match space_name {
        "DeviceCMYK" | "CMYK" => {
            // Table 149 row 1: DeviceCMYK specified directly. The
            // graphics-state CMYK quadruple is the source. When the
            // colour space is named DeviceCMYK but no component vector
            // landed yet (initial-colour edge case after a `cs` without
            // an `scn`), fall back to (0, 0, 0, 1) — the spec's §8.6.8
            // initial colour for DeviceCMYK. ~keep
            let cmyk = color_cmyk.unwrap_or((0.0, 0.0, 0.0, 1.0));
            Some(OverprintSource {
                class: SourceCsClass::DeviceCmykDirect,
                cmyk,
            })
        }
        "DeviceGray" | "G" | "CalGray" => {
            // Table 149 row 2: DeviceGray maps to CMYK as (0, 0, 0, 1-g)
            // per the standard gray→CMYK conversion (used by the
            // device-space paint pipeline and §10.3.5). ~keep
            let g = components.first().copied().unwrap_or(color_rgb.0);
            let k = (1.0 - g).clamp(0.0, 1.0);
            Some(OverprintSource {
                class: SourceCsClass::OtherProcess,
                cmyk: (0.0, 0.0, 0.0, k),
            })
        }
        "DeviceRGB" | "RGB" | "CalRGB" => {
            // Table 149 row 2: DeviceRGB maps to CMYK via the §10.3.5
            // additive-clamp inverse `C = 1 - R`, `M = 1 - G`,
            // `Y = 1 - B`, `K = 0`. ~keep
            let r = components.first().copied().unwrap_or(color_rgb.0);
            let g = components.get(1).copied().unwrap_or(color_rgb.1);
            let b = components.get(2).copied().unwrap_or(color_rgb.2);
            let c = (1.0 - r).clamp(0.0, 1.0);
            let m = (1.0 - g).clamp(0.0, 1.0);
            let y = (1.0 - b).clamp(0.0, 1.0);
            Some(OverprintSource {
                class: SourceCsClass::OtherProcess,
                cmyk: (c, m, y, 0.0),
            })
        }
        _ => {
            // Composite-named space — Separation, DeviceN, ICCBased,
            // Indexed, Pattern. The spot lanes (if any) are mirrored
            // separately by `mirror_spot_paint_into_sidecar_with_coverage`;
            // here we only need to know the process-side rule for the
            // four CMYK channels.
            //
            // Dispatch precedence:
            //
            // 1. `color_cmyk` populated — DeviceN /Process attribution
            //    (§8.6.6.5) is in play and the source CMYK was
            //    reconstructed in `SetFillColorN`. Process lanes follow
            //    Table 149 row 2 "any other process colour space"
            //    regardless of whether a spot tail is also present:
            //    the spot tail's tints land via the spot mirror, but
            //    the process tail's tints still drive the process
            //    channels via `B = c_s`. Mixed DeviceN /Process+spot
            //    must NOT preserve backdrop on the process lanes — the
            //    process tints are sourced from the same `scn` and
            //    contribute to the C/M/Y/K plates.
            //
            // 2. `spot_inks` non-empty (no process CMYK) — Separation
            //    or DeviceN with NO valid process attribution. Table 149
            //    row 3: unnamed process lanes preserve backdrop; the
            //    named spot lanes are handled by the spot mirror.
            //    `PageRenderer::overprint_source` refines this class to
            //    `NamedProcess` when a colorant is Cyan, Magenta, Yellow
            //    or Black, whose plates then take the source tint.
            //
            // 3. Otherwise — ICCBased / Pattern / Indexed / DeviceN
            //    /Process whose /Process /ColorSpace the dispatcher
            //    could not resolve (CalRGB / CalGray array forms,
            //    malformed /Components per
            //    HONEST_GAP_DEVICEN_PROCESS_MISMATCHED_NAMES). Falls
            //    under Table 149 row 2; recover CMYK from the
            //    convert-from-RGB additive-clamp inverse so the
            //    per-process-channel `B = c_s` rule has a defensible
            //    source value. ~keep
            if let Some(cmyk) = color_cmyk {
                Some(OverprintSource {
                    class: SourceCsClass::OtherProcess,
                    cmyk,
                })
            } else if !spot_inks.is_empty() {
                Some(OverprintSource {
                    class: SourceCsClass::SeparationOrDeviceN,
                    cmyk: (0.0, 0.0, 0.0, 0.0),
                })
            } else {
                let (r, g, b) = color_rgb;
                let c = (1.0 - r).clamp(0.0, 1.0);
                let m = (1.0 - g).clamp(0.0, 1.0);
                let y = (1.0 - b).clamp(0.0, 1.0);
                Some(OverprintSource {
                    class: SourceCsClass::OtherProcess,
                    cmyk: (c, m, y, 0.0),
                })
            }
        }
    }
}

/// Which ink an image paint writes into the sidecar itself: its own process colour, the tints of
/// its Separation or DeviceN samples, or a stencil's current colour.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageInk {
    OwnColour,
    Spot,
    Stencil,
}

impl ImageInk {
    fn of(own_colour: bool, spot: bool, stencil: bool) -> Option<Self> {
        match (own_colour, spot, stencil) {
            (true, _, _) => Some(Self::OwnColour),
            (_, true, _) => Some(Self::Spot),
            (_, _, true) => Some(Self::Stencil),
            _ => None,
        }
    }
}

/// Where [`PageRenderer::mirror_spot_image_into_sidecar`] writes one colorant's tints: a process
/// channel of the CMYK plane or a spot lane.
#[derive(Clone, Copy)]
enum TintTarget {
    Process(usize),
    Lane(usize),
}

/// Composes the per-pixel tints of `paint`, a DeviceGray repaint whose gray is the tint, or the
/// `fixed` tint, into `tints` at coverage times `opacity` in `mode` (§11.3.3, §11.7.4.2).
/// `painted` is a spot lane's alpha, joined with the paint's; a process plate has none and blends
/// as opaque.
fn compose_tint_paint<'a>(
    paint: &Pixmap,
    tints: impl Iterator<Item = &'a mut u8>,
    mut painted: Option<&mut [u8]>,
    mode: &str,
    opacity: f32,
    fixed: Option<f32>,
) {
    for (index, (source, tint)) in paint.data().as_chunks::<4>().0.iter().zip(tints).enumerate() {
        if source[3] == 0 {
            continue;
        }
        let coverage = f32::from(source[3]) / 255.0;
        let t_s = fixed.unwrap_or_else(|| (f32::from(source[0]) / 255.0 / coverage).clamp(0.0, 1.0));
        let alpha = (coverage * opacity).clamp(0.0, 1.0);
        let t_b = f32::from(*tint) / 255.0;
        let backdrop = painted.as_deref_mut().and_then(|painted| painted.get_mut(index));
        let a_b = backdrop.as_deref().map_or(1.0, |alpha| f32::from(*alpha) / 255.0);
        let blended = crate::rendering::sidecar::blend_subtractive_tint(mode, t_b, a_b, t_s);
        *tint = (((1.0 - alpha) * t_b + alpha * blended).clamp(0.0, 1.0) * 255.0).round() as u8;
        if let Some(backdrop) = backdrop {
            *backdrop = ((a_b + alpha - a_b * alpha).clamp(0.0, 1.0) * 255.0).round() as u8;
        }
    }
}

/// `space` resolved, through a `/ColorSpace` resource name of `resources` when it is one.
fn resolve_named_space(space: &Object, resources: &Object, doc: &PdfDocument) -> Object {
    let space = doc.resolve_object(space).unwrap_or_else(|_| space.clone());
    let Some(space_name) = space.as_name() else {
        return space;
    };
    resources
        .as_dict()
        .and_then(|dict| dict.get("ColorSpace"))
        .and_then(|spaces| doc.resolve_borrowed(spaces).ok())
        .and_then(|spaces| spaces.as_dict()?.get(space_name).cloned())
        .and_then(|entry| doc.resolve_object(&entry).ok())
        .unwrap_or(space)
}

/// How [`PageRenderer::mirror_spot_image_into_sidecar`] isolates one colorant of a Separation or
/// DeviceN image: the colorant names and, for an Indexed image, its maximum index and lookup.
struct SpotImagePlan {
    colorants: Vec<String>,
    indexed: Option<(Object, Vec<u8>)>,
}

impl SpotImagePlan {
    fn new(space: &Object, resources: &Object, doc: &PdfDocument) -> Option<Self> {
        let array = space.as_array()?;
        let (base, indexed) = if array.first()?.as_name()? == "Indexed" {
            let base = resolve_named_space(array.get(1)?, resources, doc);
            let lookup = match doc.resolve_object(array.get(3)?).ok()? {
                Object::String(bytes) => bytes,
                stream @ Object::Stream { .. } => match array.get(3)?.as_reference() {
                    Some(reference) => doc.decode_stream_with_encryption(&stream, reference).ok()?,
                    None => doc.decode_stream(&stream).ok()?,
                },
                _ => return None,
            };
            (base, Some((array.get(2)?.clone(), lookup)))
        } else {
            (space.clone(), None)
        };
        let base = base.as_array()?;
        let colorants = match base.first()?.as_name()? {
            "Separation" => vec![doc.resolve_object(base.get(1)?).ok()?.as_name()?.to_string()],
            "DeviceN" => doc
                .resolve_object(base.get(1)?)
                .ok()?
                .as_array()?
                .iter()
                .map(|name| name.as_name().unwrap_or_default().to_string())
                .collect(),
            _ => return None,
        };
        Some(Self { colorants, indexed })
    }

    /// `image` repainted as DeviceGray with colorant `index`'s tint as its gray, so the gray it
    /// paints is that tint. An Indexed image keeps its indices over a one-component lookup and a
    /// one-colorant image keeps its samples. A multi-colorant image takes that colorant's samples,
    /// unpacked to 8 bits and decoded, so without the reference its data no longer needs; its
    /// colour key, which tests every colorant (§8.9.6.4), becomes a soft mask of the same pixels.
    /// `None` for a multi-colorant image on a budgeted render, whose full decode the source-image
    /// budget does not admit, or at a bit depth PDF does not define. ~keep
    fn single_colorant_image(
        &self,
        image: &Object,
        image_ref: Option<ObjectRef>,
        doc: &PdfDocument,
        index: usize,
        budgeted: bool,
    ) -> Option<(Object, Option<ObjectRef>)> {
        let Object::Stream { dict, data } = image else {
            return None;
        };
        let count = self.colorants.len();
        let mut dict = dict.clone();
        let gray = Object::Name("DeviceGray".to_string());
        if let Some((hival, lookup)) = &self.indexed {
            let single: Vec<u8> = lookup.iter().skip(index).step_by(count).copied().collect();
            let space = vec![
                Object::Name("Indexed".to_string()),
                gray,
                hival.clone(),
                Object::String(single),
            ];
            dict.insert("ColorSpace".to_string(), Object::Array(space));
            return Some((
                Object::Stream {
                    dict,
                    data: data.clone(),
                },
                image_ref,
            ));
        }
        dict.insert("ColorSpace".to_string(), gray);
        if count == 1 {
            return Some((
                Object::Stream {
                    dict,
                    data: data.clone(),
                },
                image_ref,
            ));
        }
        if budgeted {
            return None;
        }
        let integer = |key: &str| doc.resolve_object(dict.get(key)?).ok()?.as_integer();
        let bits = integer("BitsPerComponent")?;
        let width = usize::try_from(integer("Width")?).ok()?;
        let height = usize::try_from(integer("Height")?).ok()?;
        let bits = match bits {
            1 | 2 | 4 | 8 | 16 => bits as usize,
            _ => return None,
        };
        let samples = match image_ref {
            Some(reference) => doc.decode_stream_with_encryption(image, reference).ok()?,
            None => doc.decode_stream(image).ok()?,
        };
        let key: Option<Vec<i64>> = match dict.get("Mask") {
            Some(Object::Array(bounds)) if bounds.len() == count * 2 => bounds.iter().map(Object::as_integer).collect(),
            _ => None,
        };
        // The document's geometry is untrusted: bound the planes before decoding and skip the
        // replay when they do not fit. ~keep
        let max_plane_bytes = match doc.limits().max_image_bytes {
            0 => usize::MAX,
            bytes => bytes,
        };
        let pixels = width.checked_mul(height).filter(|&pixels| pixels <= max_plane_bytes)?;
        let row_bytes = width.checked_mul(count)?.checked_mul(bits)?.div_ceil(8);
        row_bytes
            .checked_mul(height)
            .filter(|&bytes| bytes <= max_plane_bytes)?;
        let max = (1u32 << bits.min(16)) - 1;
        let read = |row: &[u8], sample: usize| -> u32 {
            let bit = sample * bits;
            match bits {
                16 => {
                    u32::from(row.get(bit / 8).copied().unwrap_or(0)) << 8
                        | u32::from(row.get(bit / 8 + 1).copied().unwrap_or(0))
                }
                8 => u32::from(row.get(bit / 8).copied().unwrap_or(0)),
                _ => u32::from(row.get(bit / 8).copied().unwrap_or(0) >> (8 - bits - bit % 8)) & max,
            }
        };
        let mut plane = Vec::new();
        plane.try_reserve_exact(pixels).ok()?;
        let mut keyed = match key {
            Some(_) => {
                let mut keyed = Vec::new();
                keyed.try_reserve_exact(pixels).ok()?;
                Some(keyed)
            }
            None => None,
        };
        for y in 0..height {
            let row = samples.get(y * row_bytes..).unwrap_or_default();
            for x in 0..width {
                let raw = read(row, x * count + index);
                plane.push((raw * 255 / max) as u8);
                if let (Some(bounds), Some(keyed)) = (key.as_ref(), keyed.as_mut()) {
                    let hidden = (0..count).all(|colorant| {
                        let value = i64::from(read(row, x * count + colorant));
                        bounds[colorant * 2] <= value && value <= bounds[colorant * 2 + 1]
                    });
                    keyed.push(if hidden { 0 } else { 255 });
                }
            }
        }
        for key in ["Filter", "DecodeParms"] {
            dict.remove(key);
        }
        // A colour key cannot apply to one colorant and becomes the soft mask below; a stencil
        // `/Mask` stays, as it masks every colorant alike (§8.9.6.3). ~keep
        if matches!(dict.get("Mask"), Some(Object::Array(_))) {
            dict.remove("Mask");
        }
        dict.insert("BitsPerComponent".to_string(), Object::Integer(8));
        dict.insert("Width".to_string(), Object::Integer(width as i64));
        dict.insert("Height".to_string(), Object::Integer(height as i64));
        dict.insert("Length".to_string(), Object::Integer(plane.len() as i64));
        if let Some(Object::Array(decode)) = dict.get("Decode").cloned() {
            let pair = decode.get(index * 2..index * 2 + 2)?.to_vec();
            dict.insert("Decode".to_string(), Object::Array(pair));
        }
        if let (Some(keyed), false) = (keyed, dict.contains_key("SMask")) {
            let mask = HashMap::from([
                ("Type".to_string(), Object::Name("XObject".to_string())),
                ("Subtype".to_string(), Object::Name("Image".to_string())),
                ("Width".to_string(), Object::Integer(width as i64)),
                ("Height".to_string(), Object::Integer(height as i64)),
                ("ColorSpace".to_string(), Object::Name("DeviceGray".to_string())),
                ("BitsPerComponent".to_string(), Object::Integer(8)),
                ("Length".to_string(), Object::Integer(keyed.len() as i64)),
            ]);
            let mask = Object::Stream {
                dict: mask,
                data: bytes::Bytes::from(keyed),
            };
            dict.insert("SMask".to_string(), mask);
        }
        Some((
            Object::Stream {
                dict,
                data: bytes::Bytes::from(plane),
            },
            None,
        ))
    }
}

/// Whether `space`, a colour space entry of `resources`' content, is Separation or DeviceN, directly,
/// through a `/ColorSpace` resource name or as the base of an Indexed space (§8.6.6).
fn space_paints_spot_colours(space: &Object, resources: &Object, doc: &PdfDocument) -> bool {
    let named = |space: &Object| resolve_named_space(space, resources, doc);
    let family = |space: &Object| {
        space
            .as_array()
            .and_then(|array| array.first())
            .and_then(Object::as_name)
            .map(str::to_string)
    };
    let space = named(space);
    let base = match (
        family(&space).as_deref(),
        space.as_array().and_then(|array| array.get(1)),
    ) {
        (Some("Indexed"), Some(base)) => named(base),
        _ => space,
    };
    matches!(family(&base).as_deref(), Some("Separation" | "DeviceN"))
}

/// An RGB colour as process ink through `transform`, or the K=0 inverse of
/// [`crate::color::cmyk_to_rgb`] without one (see [`PageRenderer::rgb_to_process_transform`]).
fn convert_rgb_to_process(
    transform: Option<&crate::color::SrgbToCmykTransform>,
    (r, g, b): (f32, f32, f32),
) -> (f32, f32, f32, f32) {
    let (r, g, b) = (r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0));
    match transform {
        Some(transform) => {
            let cmyk = transform.convert_pixel([r, g, b]);
            (cmyk[0], cmyk[1], cmyk[2], cmyk[3])
        }
        None => crate::color::rgb_to_cmyk(r, g, b),
    }
}

/// Distinct colours [`PageRenderer::mirror_own_colour_paint_into_sidecar`] keeps converted, so a
/// photograph's colour cache stays a fixed size; further colours are converted each time.
const OWN_COLOUR_CACHE_ENTRIES: usize = 4096;

/// The factor a spot ink of alternate colour `ink` at coverage `alpha` multiplies a colour by, as
/// [`lay_spot_ink`] lays it over an opaque backdrop.
fn ink_factor(ink: [f32; 3], alpha: f32) -> [f32; 3] {
    ink.map(|ink| 1.0 - alpha + alpha * ink.clamp(0.0, 1.0))
}

fn multiply_factors(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] * b[0], a[1] * b[1], a[2] * b[2]]
}

/// `rgb` multiplied by a spot simulation `factor`.
fn apply_factor(rgb: [u8; 3], factor: [f32; 3]) -> [u8; 3] {
    [0, 1, 2].map(|channel| (f32::from(rgb[channel]) * factor[channel]).round().clamp(0.0, 255.0) as u8)
}

/// Lays a spot ink of alternate colour `ink` over the premultiplied `backdrop` RGBA at coverage
/// `alpha`, as subtractive inks combine: Multiply composed per §11.3.6, where the backdrop is
/// transparent the ink itself shows. Writes premultiplied RGB; the rasteriser set the alpha.
fn lay_spot_ink(dest: &mut [u8], backdrop: &[u8], ink: [f32; 3], alpha: f32) {
    let backdrop_alpha = f32::from(backdrop[3]) / 255.0;
    for ((out, &under), ink) in dest.iter_mut().zip(&backdrop[..3]).zip(ink) {
        let ink = ink.clamp(0.0, 1.0);
        let composed = f32::from(under) * (1.0 - alpha + alpha * ink) + alpha * (1.0 - backdrop_alpha) * ink * 255.0;
        *out = composed.round().clamp(0.0, 255.0) as u8;
    }
}

/// ISO 32000-1 §11.7.4.3 + §11.3.3 per-channel composed result.
///
/// Computes `c_r = α · B(c_b, c_s) + (1 − α) · c_b` for one process
/// channel, where `B` is the CompatibleOverprint blend function per
/// Table 149. The dispatch closely follows Table 149's rows; see the
/// docstring on [`PageRenderer::apply_overprint_after_paint`] for the
/// table layout.
///
/// - `class` — which Table 149 row applies.
/// - `channel` — the C/M/Y/K identity of this call.
/// - `c_s`, `c_b` — source and backdrop subtractive tints for this
///   channel.
/// - `opm` — graphics-state `/OPM` value (0 or 1).
/// - `alpha` — effective shape × opacity for the pixel.
fn compose_overprint_channel(
    class: SourceCsClass,
    channel: ProcessChannel,
    c_s: f32,
    c_b: f32,
    opm: u8,
    alpha: f32,
) -> f32 {
    let b = match class {
        SourceCsClass::DeviceCmykDirect => {
            // Table 149 row 1: B = c_s for C/M/Y/K under OPM=0 or when
            // c_s ≠ 0 under OPM=1; B = c_b for c_s == 0 under OPM=1.
            // The §11.7.4.5 NOTE 1 explicitly restricts the OPM=1
            // preserve rule to the directly-specified-DeviceCMYK case. ~keep
            if opm == 1 && c_s == 0.0 { c_b } else { c_s }
        }
        SourceCsClass::OtherProcess => {
            // Table 149 row 2: B = c_s for every process colour
            // component of the group CS regardless of OPM. ~keep
            c_s
        }
        SourceCsClass::NamedProcess(named) => {
            if named.0[channel as usize] {
                c_s
            } else {
                c_b
            }
        }
        SourceCsClass::SeparationOrDeviceN => {
            // Table 149 row 3: process colour components preserve
            // backdrop. The named-spot lanes are handled by the spot
            // sidecar mirror, not by this per-process-channel pass. ~keep
            c_b
        }
    };
    let alpha = alpha.clamp(0.0, 1.0);
    alpha * b + (1.0 - alpha) * c_b
}

/// The matrix fitting an annotation appearance to its `/Rect` (§12.5.5): the form's `/BBox`,
/// mapped through `/Matrix` and enclosed by the smallest upright rectangle, is scaled onto `/Rect`.
/// `None` when the form has no usable `/BBox` or its transformed box is degenerate on an axis; the
/// caller then keeps a plain translation to the rectangle's lower-left corner.
fn appearance_fit_matrix(dict: &HashMap<String, Object>, rect: &[f64; 4]) -> Option<Transform> {
    let Some(Object::Array(bbox)) = dict.get("BBox") else {
        return None;
    };
    let number = |array: &[Object], i: usize| array.get(i).and_then(obj_to_f32);
    let (bx0, by0, bx1, by1) = (number(bbox, 0)?, number(bbox, 1)?, number(bbox, 2)?, number(bbox, 3)?);
    let (bx0, bx1) = (bx0.min(bx1), bx0.max(bx1));
    let (by0, by1) = (by0.min(by1), by0.max(by1));

    let matrix = match dict.get("Matrix") {
        Some(Object::Array(m)) if m.len() >= 6 => Transform::from_row(
            number(m, 0).unwrap_or(1.0),
            number(m, 1).unwrap_or(0.0),
            number(m, 2).unwrap_or(0.0),
            number(m, 3).unwrap_or(1.0),
            number(m, 4).unwrap_or(0.0),
            number(m, 5).unwrap_or(0.0),
        ),
        _ => Transform::identity(),
    };

    let mut corners = [
        tiny_skia::Point::from_xy(bx0, by0),
        tiny_skia::Point::from_xy(bx1, by0),
        tiny_skia::Point::from_xy(bx1, by1),
        tiny_skia::Point::from_xy(bx0, by1),
    ];
    matrix.map_points(&mut corners);
    let tx0 = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let tx1 = corners.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let ty0 = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let ty1 = corners.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    if !(tx0.is_finite() && tx1.is_finite() && ty0.is_finite() && ty1.is_finite()) {
        return None;
    }
    let (width, height) = (tx1 - tx0, ty1 - ty0);
    if width <= f32::EPSILON || height <= f32::EPSILON {
        return None;
    }

    let (rx0, rx1) = (rect[0].min(rect[2]) as f32, rect[0].max(rect[2]) as f32);
    let (ry0, ry1) = (rect[1].min(rect[3]) as f32, rect[1].max(rect[3]) as f32);
    let (sx, sy) = ((rx1 - rx0) / width, (ry1 - ry0) / height);
    if !sx.is_finite() || !sy.is_finite() {
        return None;
    }
    Some(Transform::from_row(sx, 0.0, 0.0, sy, rx0 - sx * tx0, ry0 - sy * ty0))
}

/// A form's own `/BBox` clip combined with the clip in force at its `Do` (§8.10.2 step c, §8.5.4).
fn intersect_clips(own: Option<tiny_skia::Mask>, caller: Option<&tiny_skia::Mask>) -> Option<tiny_skia::Mask> {
    match (own, caller) {
        (Some(mut mask), Some(caller)) => {
            for (value, bound) in mask.data_mut().iter_mut().zip(caller.data().iter()) {
                *value = (*value).min(*bound);
            }
            Some(mask)
        }
        (Some(mask), None) => Some(mask),
        (None, Some(caller)) => Some(caller.clone()),
        (None, None) => None,
    }
}

/// A form's `/Matrix`, the identity when it has none.
fn copy_parent_region(parent: &Pixmap, group: &mut Pixmap, rect: PixelRect) {
    let parent_width = parent.width() as usize;
    if rect.left() == 0 && rect.top() == 0 && rect.width() == parent_width && rect.height() == parent.height() as usize
    {
        group.data_mut().copy_from_slice(parent.data());
        return;
    }
    let row_bytes = rect.width() * 4;
    for row in 0..rect.height() {
        let from = ((rect.top() + row) * parent_width + rect.left()) * 4;
        let to = row * row_bytes;
        group.data_mut()[to..to + row_bytes].copy_from_slice(&parent.data()[from..from + row_bytes]);
    }
}

fn crop_sidecar(parent: &CmykSidecar, rect: PixelRect) -> CmykSidecar {
    let mut cropped = CmykSidecar::new(rect.width() as u32, rect.height() as u32, parent.spot_names().to_vec());
    let parent_width = parent.dims().0 as usize;
    let parent_pixels = parent_width * parent.dims().1 as usize;
    let local_pixels = rect.width() * rect.height();
    let row_bytes = rect.width() * 4;
    for row in 0..rect.height() {
        let from = ((rect.top() + row) * parent_width + rect.left()) * 4;
        let to = row * row_bytes;
        cropped.cmyk_mut()[to..to + row_bytes].copy_from_slice(&parent.cmyk()[from..from + row_bytes]);
    }
    for plane in 0..parent.spot_names().len() * 2 {
        for row in 0..rect.height() {
            let from = plane * parent_pixels + (rect.top() + row) * parent_width + rect.left();
            let to = plane * local_pixels + row * rect.width();
            cropped.spot_state_mut()[to..to + rect.width()]
                .copy_from_slice(&parent.spot_state()[from..from + rect.width()]);
        }
    }
    cropped
}

fn form_matrix(dict: &HashMap<String, Object>) -> Transform {
    if let Some(Object::Array(arr)) = dict.get("Matrix") {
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
        Transform::from_row(get_f32(0), get_f32(1), get_f32(2), get_f32(3), get_f32(4), get_f32(5))
    } else {
        Transform::identity()
    }
}

/// A form's `/BBox` in its own space, grown by half a device pixel under `transform`; `None` when
/// there is no box or it has no extent.
fn form_bbox_rect(dict: &HashMap<String, Object>, doc: &PdfDocument, transform: Transform) -> Option<tiny_skia::Rect> {
    let Ok(Object::Array(arr)) = doc.resolve_object(dict.get("BBox")?) else {
        return None;
    };
    if arr.len() < 4 {
        return None;
    }
    let number = |i: usize| -> Option<f32> {
        match doc.resolve_object(arr.get(i)?).ok()? {
            Object::Real(v) => Some(v as f32),
            Object::Integer(v) => Some(v as f32),
            _ => None,
        }
    };
    let (x0, y0, x1, y1) = (number(0)?, number(1)?, number(2)?, number(3)?);
    if (x1 - x0).abs() <= f32::EPSILON || (y1 - y0).abs() <= f32::EPSILON {
        return None;
    }
    let rect = tiny_skia::Rect::from_ltrb(x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1))?;

    // Grown by half a device pixel: producers size /BBox to exactly the geometry inside it, whose
    // edge pixels are already partially covered, and clipping them again by partial coverage would
    // lighten a one-pixel ring that other renderers leave alone.
    let scale_x = transform.sx.hypot(transform.ky).abs();
    let scale_y = transform.kx.hypot(transform.sy).abs();
    let inflate_x = if scale_x > f32::EPSILON { 0.5 / scale_x } else { 0.0 };
    let inflate_y = if scale_y > f32::EPSILON { 0.5 / scale_y } else { 0.0 };
    let rect = tiny_skia::Rect::from_ltrb(
        rect.left() - inflate_x,
        rect.top() - inflate_y,
        rect.right() + inflate_x,
        rect.bottom() + inflate_y,
    )
    .unwrap_or(rect);
    Some(rect)
}

/// Rasterises a form's `/BBox` (in its own space, under `transform`) as a clip mask.
///
/// Returns `None` when there is nothing usable to clip to: no box, a zero-extent box (honouring it
/// would erase the form) or a box that cannot be rasterised.
fn form_bbox_clip(
    dict: &HashMap<String, Object>,
    doc: &PdfDocument,
    pixmap: &Pixmap,
    transform: Transform,
) -> Option<tiny_skia::Mask> {
    let rect = form_bbox_rect(dict, doc, transform)?;
    let mut builder = PathBuilder::new();
    builder.push_rect(rect);
    let path = builder.finish()?;
    if !device_bounds_rasterizable(&path, transform) {
        // A box wholly off the raster shows nothing of the form; one that merely exceeds
        // the precision limit but reaches the raster restricts nothing visible. ~keep
        if crate::rendering::device_bounds_miss_pixmap(&path, transform, pixmap.width(), pixmap.height()) {
            return tiny_skia::Mask::new(pixmap.width(), pixmap.height());
        }
        return None;
    }
    let mut mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;
    mask.fill_path(&path, tiny_skia::FillRule::Winding, true, transform);
    Some(mask)
}

fn apply_pending_clip(
    pending_clip: &mut Option<(tiny_skia::Path, tiny_skia::FillRule)>,
    clip_stack: &mut Vec<Option<Arc<tiny_skia::Mask>>>,
    pixmap: &Pixmap,
    base_transform: Transform,
    gs_stack: &GraphicsStateStack,
) {
    if let Some((path, fill_rule)) = pending_clip.take() {
        #[cfg(test)]
        APC_MATERIALIZED.with(|count| count.set(count.get() + 1));
        let gs = gs_stack.current();
        let transform = combine_transforms(base_transform, &gs.ctm);

        // A clip path beyond f32 device precision cannot be rasterized.
        // Drop the clip rather than materialize an empty mask — an empty
        // mask would erase every subsequent draw on the page. ~keep
        if !device_bounds_rasterizable(&path, transform) {
            // A clip wholly off the pixmap excludes the whole page, so it
            // clips everything away; one that merely exceeds the precision
            // limit but reaches the page restricts nothing visible. ~keep
            if crate::rendering::device_bounds_miss_pixmap(&path, transform, pixmap.width(), pixmap.height()) {
                tracing::debug!(
                    "clip lies wholly off-pixmap and cannot be rasterized: {:?}",
                    path.bounds()
                );
                if let Some(empty) = tiny_skia::Mask::new(pixmap.width(), pixmap.height()) {
                    if let Some(slot) = clip_stack.last_mut() {
                        *slot = Some(Arc::new(empty));
                    }
                }
                return;
            }
            tracing::debug!("skipping clip beyond f32 device precision: {:?}", path.bounds());
            return;
        }

        let Some(slot) = clip_stack.last_mut() else {
            return;
        };
        match slot {
            // Intersect the new clip path into the current scope's mask.
            // tiny_skia::Mask::intersect_path allocates one submask,
            // rasterizes the path into it, then folds it into `self` via the
            // library's rounded `(a*b)/255` premultiply. `q` shares the
            // parent's mask rather than copying it, so `make_mut` copies it
            // only here, when a scope that still shares it narrows it. ~keep
            Some(existing_mask) => {
                Arc::make_mut(existing_mask).intersect_path(&path, fill_rule, true, transform);
            }
            None => {
                let mut new_mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height()).unwrap();
                new_mask.fill_path(&path, fill_rule, true, transform);
                *slot = Some(Arc::new(new_mask));
            }
        }
    }
}

/// Build a `tiny_skia::Mask` that clips an axial shading to the
/// gradient slab defined by `/Extend`. Returns `None` for the
/// `[true true]` case (no clipping needed beyond the inherited
/// `clip_mask`, which the caller handles directly).
///
/// The slab is the strip between the two lines perpendicular to the
/// axis through `p0` and `p1`. Asymmetric extends paint the strip
/// plus one half-plane past the extended end. The returned mask is
/// the intersection of the slab with the inherited `clip_mask`.
fn build_axial_extend_clip(
    pixmap: &Pixmap,
    transform: Transform,
    [p0, p1]: [tiny_skia::Point; 2],
    [extend_start, extend_end]: [bool; 2],
    inherited: Option<&tiny_skia::Mask>,
) -> Option<tiny_skia::Mask> {
    if extend_start && extend_end {
        return None;
    }

    let w = pixmap.width() as f32;
    let h = pixmap.height() as f32;

    // Axis vector (device-space) and unit-normal perpendicular. A
    // degenerate axis (p0 ≈ p1) collapses to a zero-area gradient; no
    // valid slab can be constructed, so skip the extra clip and let
    // the inherited mask carry through. ~keep
    let dx = p1.x - p0.x;
    let dy = p1.y - p0.y;
    let len = (dx * dx + dy * dy).sqrt();
    if !len.is_finite() || len < 1.0e-6 {
        return None;
    }
    let ux = dx / len;
    let uy = dy / len;
    let px = -uy;
    let py = ux;

    // Far perpendicular extent — large enough to cover the pixmap
    // diagonal from any axis position. Using 4× the diagonal stays
    // robust against off-page axis endpoints. The slab is built in shading
    // space, so the diagonal is carried back through the inverse transform. ~keep
    let inverse = transform.invert()?;
    let to_shading = inverse.sx.abs() + inverse.kx.abs() + inverse.ky.abs() + inverse.sy.abs();
    let diag = (w * w + h * h).sqrt() * to_shading;
    let far_perp = 4.0 * diag;

    // The "axis-direction" extent must reach past the pixmap from
    // either endpoint when /Extend on that side is true. Same 4×
    // diagonal margin keeps the test robust. ~keep
    let far_axis_start = if extend_start { 4.0 * diag } else { 0.0 };
    let far_axis_end = if extend_end { 4.0 * diag } else { 0.0 };

    // Four corners of the slab polygon, walking
    // (start_minus_perp, start_plus_perp, end_plus_perp, end_minus_perp)
    // so the polygon is convex / non-self-intersecting. ~keep
    let start_x = p0.x - far_axis_start * ux;
    let start_y = p0.y - far_axis_start * uy;
    let end_x = p1.x + far_axis_end * ux;
    let end_y = p1.y + far_axis_end * uy;
    let mut pb = PathBuilder::new();
    pb.move_to(start_x - far_perp * px, start_y - far_perp * py);
    pb.line_to(start_x + far_perp * px, start_y + far_perp * py);
    pb.line_to(end_x + far_perp * px, end_y + far_perp * py);
    pb.line_to(end_x - far_perp * px, end_y - far_perp * py);
    pb.close();
    let path = pb.finish()?;

    let mut mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;
    guarded_mask_fill_path(&mut mask, &path, tiny_skia::FillRule::Winding, true, transform);
    Some(intersect_with_inherited(mask, inherited))
}

/// Build a `tiny_skia::Mask` that clips a radial shading to the
/// gradient region defined by `/Extend`. Returns `None` for the
/// `[true true]` case.
///
/// Strategy for the common `r0 < r1` case:
/// * `Extend[1] = false` → exclude pixels outside the outer circle.
/// * `Extend[0] = false` → exclude pixels inside the inner circle
///   (forms an annulus when combined with the outer exclusion).
fn build_radial_extend_clip(
    pixmap: &Pixmap,
    transform: Transform,
    start: (tiny_skia::Point, f32),
    end: (tiny_skia::Point, f32),
    extend_start: bool,
    extend_end: bool,
    inherited: Option<&tiny_skia::Mask>,
) -> Option<tiny_skia::Mask> {
    if extend_start && extend_end {
        return None;
    }

    let (c0, r0) = start;
    let (c1, r1) = end;

    // For non-concentric circles the spec's family-of-circles cone
    // shape is more complex than a simple annulus; the best-effort
    // approximation here is the union of the disks at each end. This
    // captures the common "spotlight" pattern (small inner point,
    // large outer circle) without painting outside the outer circle.
    //
    // When `Extend[0] = false` we also exclude the inner disk
    // (subtract it via an even-odd fill rule). ~keep
    let mut mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;

    let outer_in_device_space = extend_end;
    let outer_path = {
        let mut pb = PathBuilder::new();
        if !extend_end {
            // Outer boundary is the outer circle plus the inner
            // circle padded outward (for the inner-padded extend-true
            // case we just use the outer circle). ~keep
            pb.push_circle(c1.x, c1.y, r1.max(1.0e-3));
        } else {
            // No outer-side clip: the outer boundary is the full
            // pixmap rectangle. ~keep
            let rect = tiny_skia::Rect::from_xywh(0.0, 0.0, pixmap.width() as f32, pixmap.height() as f32)?;
            pb.push_rect(rect);
        }
        pb.finish()?
    };
    guarded_mask_fill_path(
        &mut mask,
        &outer_path,
        tiny_skia::FillRule::Winding,
        true,
        if outer_in_device_space {
            Transform::identity()
        } else {
            transform
        },
    );

    if !extend_start && r0 > 1.0e-3 {
        // Subtract the inner disk by painting black into the mask.
        // tiny-skia's `Mask` is a single-channel u8 buffer; "subtract"
        // by filling the inner path into a fresh inner-mask and then
        // multiplying mask by (1 - inner_mask). ~keep
        let mut inner_mask = tiny_skia::Mask::new(pixmap.width(), pixmap.height())?;
        let mut pb = PathBuilder::new();
        pb.push_circle(c0.x, c0.y, r0);
        if let Some(inner_path) = pb.finish() {
            guarded_mask_fill_path(
                &mut inner_mask,
                &inner_path,
                tiny_skia::FillRule::Winding,
                true,
                transform,
            );
            let outer_data = mask.data_mut();
            let inner_data = inner_mask.data();
            for i in 0..outer_data.len() {
                let outside_inner = 255u32 - inner_data[i] as u32;
                outer_data[i] = ((outer_data[i] as u32 * outside_inner) / 255) as u8;
            }
        }
    }

    Some(intersect_with_inherited(mask, inherited))
}

/// Multiply the per-pixel coverage of `mask` by the inherited
/// `clip_mask` so the gradient is bounded by both at once.
fn intersect_with_inherited(mut mask: tiny_skia::Mask, inherited: Option<&tiny_skia::Mask>) -> tiny_skia::Mask {
    if let Some(existing) = inherited {
        let data = mask.data_mut();
        let other = existing.data();
        // Both masks are sized to the pixmap, so the buffers match. ~keep
        let n = data.len().min(other.len());
        for i in 0..n {
            data[i] = ((data[i] as u32 * other[i] as u32) / 255) as u8;
        }
    }
    mask
}

fn trace_ccitt_mask_decode_failure(error: &Error) {
    crate::error::trace_recovery("decode_ccitt_image_mask", error);
}

#[cfg(test)]
#[path = "latin_font_fallback_tests.rs"]
mod latin_font_fallback_tests;

#[cfg(test)]
#[path = "page_renderer_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "tiling_budget_tests.rs"]
mod tiling_budget_tests;

/// Allocation probes for `tests/image_budget_peak.rs`: each pairs an operation `render_image` runs
/// with the bytes the image budget charges for it, so a counting allocator can hold one against the
/// other.
#[cfg(feature = "budget-probe")]
#[doc(hidden)]
pub mod budget_probe {
    /// What the image budget charges an in-place decode of `bytes` beyond the caller's encoded
    /// buffer and canvas, or `None` for a JPEG it would not decode in place.
    pub fn in_place_decode_bound(bytes: &[u8]) -> Option<u64> {
        super::image_budget::single_scan_frame(bytes)
            .then(|| super::image_budget::in_place_decode_bytes(bytes).ok())
            .flatten()
    }

    /// Decode `bytes` in place at its `frame` size, as `render_image` does, returning that size.
    pub fn decode_in_place(bytes: &[u8], frame: (u32, u32)) -> crate::Result<(u32, u32)> {
        super::image_budget::decode_jpeg_into_rgba(bytes, frame).map(|image| image.dimensions())
    }

    /// What the image budget charges a pre-resize of a `source` RGBA raster to `target`.
    pub fn resize_bound(source: (u32, u32), target: (u32, u32)) -> u64 {
        super::image_budget::resize_working_bytes(source, target)
    }

    /// Pre-resize the RGBA `pixels` of a `source` raster to `target` as `render_image` does,
    /// returning the length of the resized raster.
    pub fn resize(pixels: &[u8], source: (u32, u32), target: (u32, u32)) -> Option<usize> {
        super::raster_budget::resize_rgba(pixels, source.0, source.1, target.0, target.1).map(|resized| resized.len())
    }

    /// The peak the image budget models for `render_image`'s native downscale of a `source` raster of
    /// `components` bytes per pixel to `target`, the source raster included.
    pub fn native_downscale_bound(source: (u32, u32), target: (u32, u32), components: u8) -> u64 {
        super::image_budget::native_downscale_peak_bytes(source, target, components)
    }

    /// Resize `samples` in their own pixel format, free them and widen the result to RGBA, as
    /// `render_image` does, returning the length of the RGBA raster.
    pub fn native_downscale(samples: Vec<u8>, source: (u32, u32), target: (u32, u32), components: u8) -> Option<usize> {
        let resized = super::raster_budget::resize_samples(&samples, source, target, components)?;
        drop(samples);
        Some(super::widen_native(resized, components).len())
    }
}

// Colour resolutions this thread ran and graphics states the paint helper cloned for them, so a test can
// bound the per-paint cost of the resolution pipeline without timing a render. ~keep
#[cfg(test)]
thread_local! {
    static PIPELINE_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PIPELINE_GS_CLONES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
#[path = "pipeline_work_tests.rs"]
mod pipeline_work_tests;

#[cfg(test)]
#[path = "xobject_lookup_tests.rs"]
mod xobject_lookup_tests;

#[cfg(test)]
#[path = "image_budget_tests.rs"]
mod image_budget_tests;

#[cfg(test)]
#[path = "path_operators_tests.rs"]
mod path_operators_tests;

#[cfg(test)]
#[path = "sampled_function_tests.rs"]
mod sampled_function_tests;

#[cfg(test)]
#[path = "spot_mirror_tests.rs"]
mod spot_mirror_tests;

#[cfg(test)]
#[path = "own_colour_mirror_tests.rs"]
mod own_colour_mirror_tests;

#[cfg(test)]
#[path = "zero_dimension_image_tests.rs"]
mod zero_dimension_image_tests;

#[cfg(test)]
#[path = "soft_masked_image_tests.rs"]
mod soft_masked_image_tests;

#[cfg(test)]
#[path = "diagnostic_kind_tests.rs"]
mod diagnostic_kind_tests;
