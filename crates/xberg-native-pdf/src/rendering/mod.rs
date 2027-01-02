//! Page rendering module for converting PDF pages to images.
//!
//! This module provides functionality to render PDF pages to raster images
//! using the pure-Rust `tiny-skia` library.
//!
//! ## Features
//!
//! - Render pages to PNG/JPEG images
//! - Configurable DPI and image quality
//! - Support for text, paths, and images
//! - Transparency and blend modes
//!
//! ## Example
//!
//! ```ignore
//! use xberg_native_pdf::PdfDocument;
//! use xberg_native_pdf::rendering::{RenderOptions, render_page};
//!
//! let doc = PdfDocument::open("document.pdf")?;
//! let image = render_page(&doc, 0, &RenderOptions::default())?;
//! image.save("page1.png")?;
//! ```
//!
//! ## Architecture
//!
//! The rendering pipeline:
//!
//! 1. Parse page content stream into operators
//! 2. Execute operators against graphics state machine
//! 3. Rasterize paths, text, and images to tiny-skia pixmap
//! 4. Convert to output format (PNG/JPEG)

pub(crate) mod blend_nonsep;
pub(crate) mod ext_gstate;
mod generic_font_families;
pub(crate) mod mesh_shading;
pub(crate) mod page_renderer;
mod path_rasterizer;
pub(crate) mod resolution;
pub(crate) mod separation_renderer;
/// Form XObject invocations one page render may run, in transparency groups or not.
const MAX_FORM_INVOCATIONS: usize = 100_000;
/// Paint operators one page render may run inside Form XObjects and transparency groups.
const MAX_PAINT_OPERATIONS: usize = 1_000_000;

/// CMYK + spot-ink compositing sidecar used by the page renderer to
/// hold the §11.4 transparency-composite state during a page render.
///
/// Public so integration tests can drive the §11.7.4.2 dispatch
/// classifier ([`crate::rendering::sidecar::BlendModeClass`]) directly
/// without going through a rendered pixmap. Internal storage types
/// (`CmykSidecar`) remain `pub(crate)`.
pub mod sidecar;
mod text_contrast_probe;
mod text_rasterizer;

pub(crate) use text_rasterizer::{clear_font_file_cache, set_font_file_cache_budget};

#[doc(hidden)]
pub use text_rasterizer::system_fontdb_initialized;

#[cfg(feature = "budget-probe")]
#[doc(hidden)]
pub use page_renderer::budget_probe;
pub use page_renderer::{FontSource, ImageFormat, PageRenderer, RenderOptions, RenderedImage};
pub use separation_renderer::{SeparationPlate, render_separation, render_separations};

use crate::content::GraphicsState;
use crate::error::Result;
use tiny_skia::{Color, Paint};

/// The dash of a `d` operator. ISO 32000-1 §8.4.3.6 repeats the array cyclically, so an odd-length
/// array alternates dash and gap across two passes; tiny-skia accepts only even lengths.
pub(crate) fn stroke_dash((array, phase): &(Vec<f32>, f32)) -> Option<tiny_skia::StrokeDash> {
    let mut array = array.clone();
    if array.len() % 2 != 0 {
        array.extend_from_within(..);
    }
    tiny_skia::StrokeDash::new(array, *phase)
}

/// Create a Paint configured for fill operations from graphics state.
pub(crate) fn create_fill_paint(gs: &GraphicsState, blend_mode: &str) -> Paint<'static> {
    let (r, g, b) = gs.fill_color_rgb;
    let mut paint = Paint::default();

    // Note: render_mode == 3 (invisible text) is handled in the text rendering path,
    // not here, since this paint is also used for non-text fills (paths, shapes). ~keep
    paint.set_color(Color::from_rgba(r, g, b, gs.fill_alpha).unwrap_or(Color::BLACK));

    paint.anti_alias = true;

    if blend_mode != "Normal" {
        paint.blend_mode = pdf_blend_mode_to_skia(blend_mode);
    }

    paint
}

/// Create a Paint configured for stroke operations from graphics state.
pub(crate) fn create_stroke_paint(gs: &GraphicsState, blend_mode: &str) -> Paint<'static> {
    let (r, g, b) = gs.stroke_color_rgb;
    let mut paint = Paint::default();
    paint.set_color(Color::from_rgba(r, g, b, gs.stroke_alpha).unwrap_or(Color::BLACK));
    paint.anti_alias = true;

    if blend_mode != "Normal" {
        paint.blend_mode = pdf_blend_mode_to_skia(blend_mode);
    }

    paint
}

/// Convert PDF blend mode to tiny-skia.
pub(crate) fn pdf_blend_mode_to_skia(mode: &str) -> tiny_skia::BlendMode {
    match mode {
        "Normal" => tiny_skia::BlendMode::SourceOver,
        "Multiply" => tiny_skia::BlendMode::Multiply,
        "Screen" => tiny_skia::BlendMode::Screen,
        "Overlay" => tiny_skia::BlendMode::Overlay,
        "Darken" => tiny_skia::BlendMode::Darken,
        "Lighten" => tiny_skia::BlendMode::Lighten,
        "ColorDodge" => tiny_skia::BlendMode::ColorDodge,
        "ColorBurn" => tiny_skia::BlendMode::ColorBurn,
        "HardLight" => tiny_skia::BlendMode::HardLight,
        "SoftLight" => tiny_skia::BlendMode::SoftLight,
        "Difference" => tiny_skia::BlendMode::Difference,
        "Exclusion" => tiny_skia::BlendMode::Exclusion,
        _ => tiny_skia::BlendMode::SourceOver,
    }
}

/// Largest device-space coordinate a path may reach and still be handed to
/// tiny_skia. 2^24 is where f32 stops representing adjacent integers, but it
/// is not the operative bound: tiny_skia clips edges against the pixmap
/// (`edge_clipper.rs`, engaged whenever a path is not contained in the clip)
/// and keeps rasterizing well past that. The bound that matters is where the
/// rasterizer actually gives up — beyond it the antialiased run accounting
/// desynchronizes and panics (`alpha_runs.rs` `unwrap` on a run past the
/// accumulated buffer).
///
/// Measured against tiny_skia 0.12 at 72 dpi: fills and cubics alike still
/// rasterize correctly at 5e8 device units and produce nothing at 7e8, so
/// the bound is the last value confirmed to work. Only 5e8..7e8 is
/// unmeasured, and a draw landing in it is dropped although the rasterizer
/// would have coped. The decade below was measured too, because a real
/// document turned out to live there: a page in the corpus fills to 1.3e8
/// device units, which an earlier 1e8 bound discarded.
const MAX_DEVICE_COORD: f64 = 5.0e8;

/// The rectangle a page is rendered to: its `/CropBox` clipped to the `/MediaBox`, or the media box
/// when there is no crop box. ISO 32000-1:2008 Table 30 clips page contents to the crop box and
/// §14.11.2 takes it as its intersection with the media box. A crop box that misses the media box
/// describes nothing to show and falls back to the media box.
pub(crate) fn page_render_box(
    media_box: &crate::geometry::Rect,
    crop_box: Option<&crate::geometry::Rect>,
) -> crate::geometry::Rect {
    let span = |origin: f32, extent: f32| (origin.min(origin + extent), origin.max(origin + extent));
    let (m_x0, m_x1) = span(media_box.x, media_box.width);
    let (m_y0, m_y1) = span(media_box.y, media_box.height);
    let normalized_media = crate::geometry::Rect::from_points(m_x0, m_y0, m_x1, m_y1);
    let Some(crop) = crop_box else {
        return normalized_media;
    };
    let (c_x0, c_x1) = span(crop.x, crop.width);
    let (c_y0, c_y1) = span(crop.y, crop.height);
    let (x0, y0, x1, y1) = (c_x0.max(m_x0), c_y0.max(m_y0), c_x1.min(m_x1), c_y1.min(m_y1));
    if x1 <= x0 || y1 <= y0 {
        return normalized_media;
    }
    crate::geometry::Rect::from_points(x0, y0, x1, y1)
}

/// The page extent in points after the `/Rotate` turn, as `(width, height)`.
pub(crate) fn rotated_page_extent(page_box: &crate::geometry::Rect, rotation: i32) -> (f32, f32) {
    if matches!(rotation.rem_euclid(360), 90 | 270) {
        (page_box.height, page_box.width)
    } else {
        (page_box.width, page_box.height)
    }
}

/// The base transform from PDF user space to device pixels, including the `/Rotate` turn and the
/// y-up to y-down flip. Every case has a negative determinant (the flip contributes one reflection
/// and a quarter turn none), so a positive one is a mirror image. Shared by the composite and the
/// separation renderers so the two cannot disagree about which way a page faces. `rotation` may be
/// negative; it is normalised here.
pub(crate) fn page_base_transform(page_box: &crate::geometry::Rect, rotation: i32, scale: f32) -> tiny_skia::Transform {
    use tiny_skia::Transform;
    let origin = Transform::from_translate(-page_box.x, -page_box.y);
    let (_, page_h) = rotated_page_extent(page_box, rotation);
    match rotation.rem_euclid(360) {
        90 => origin.post_concat(Transform::from_row(0.0, scale, scale, 0.0, 0.0, 0.0)),
        180 => origin
            .post_scale(-scale, scale)
            .post_translate(page_box.width * scale, 0.0),
        270 => origin.post_concat(Transform::from_row(
            0.0,
            -scale,
            -scale,
            0.0,
            page_box.height * scale,
            page_box.width * scale,
        )),
        _ => origin.post_scale(scale, -scale).post_translate(0.0, page_h * scale),
    }
}

/// How far a stroke's outline may reach from its centerline, in device
/// units, before the width is narrowed. Measured separately from
/// [`MAX_DEVICE_COORD`] because it is a separate failure: a 10x10 rect
/// strokes correctly at width 1e9 (outline reach 5e9) and aborts the process
/// at 1e10 (5e10), even though the centerline is only ten units across. 5e8
/// keeps every width measured to rasterize, and its interior 5e8..5e10 is
/// likewise unmeasured.
const MAX_DEVICE_STROKE_REACH: f64 = 5.0e8;

/// Device-space bounds of `path` as `[min_x, min_y, max_x, max_y]`. `None`
/// when a corner is not finite — geometry we cannot place on the pixmap at
/// all.
fn device_bounds(path: &tiny_skia::Path, transform: tiny_skia::Transform) -> Option<[f64; 4]> {
    let (sx, kx, ky, sy, tx, ty) = (
        f64::from(transform.sx),
        f64::from(transform.kx),
        f64::from(transform.ky),
        f64::from(transform.sy),
        f64::from(transform.tx),
        f64::from(transform.ty),
    );
    let b = path.bounds();
    let (left, top) = (f64::from(b.left()), f64::from(b.top()));
    let (right, bottom) = (f64::from(b.right()), f64::from(b.bottom()));
    let mut out = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for (x, y) in [(left, top), (right, top), (left, bottom), (right, bottom)] {
        let dx = sx * x + kx * y + tx;
        let dy = ky * x + sy * y + ty;
        if !dx.is_finite() || !dy.is_finite() {
            return None;
        }
        out[0] = out[0].min(dx);
        out[1] = out[1].min(dy);
        out[2] = out[2].max(dx);
        out[3] = out[3].max(dy);
    }
    Some(out)
}

/// Whether a path's device-space bounds are representable enough to
/// rasterize. Used at the clip sites, which have no pixmap to cull against.
pub(crate) fn device_bounds_rasterizable(path: &tiny_skia::Path, transform: tiny_skia::Transform) -> bool {
    device_bounds(path, transform).is_some_and(|b| b.iter().all(|c| c.abs() <= MAX_DEVICE_COORD))
}

/// Whether a path's device bounds have no area inside a `width` x `height`
/// pixmap (a box that only touches its edge counts as outside). Tells an unrasterizable clip that excludes the whole page (which must
/// hide everything, ISO 32000-1 8.5.4) from one that is merely enormous but still
/// reaches the page (which restricts nothing visible and is safe to drop).
/// Non-finite bounds conclude nothing and are not "outside".
pub(crate) fn device_bounds_miss_pixmap(
    path: &tiny_skia::Path,
    transform: tiny_skia::Transform,
    width: u32,
    height: u32,
) -> bool {
    device_bounds(path, transform).is_some_and(|[min_x, min_y, max_x, max_y]| {
        max_x <= 0.0 || max_y <= 0.0 || min_x >= f64::from(width) || min_y >= f64::from(height)
    })
}

/// Whether a draw is worth handing to tiny_skia for a `width` x `height`
/// pixmap. Two independent questions that must not be conflated:
///
/// * Can the ink reach the pixmap? `device_reach` is how far the paint
///   spreads past the path itself (nothing for a fill, the outline reach for
///   a stroke). If it still misses, the draw paints nothing and dropping it
///   is free. This is the only test the untrimmed bounds are entitled to
///   fail — a box that runs off the page says nothing about whether the
///   shape covers the page, and `0 0 1e8 1e8 re f` on a 100 x 100 page
///   covers it completely.
/// * Is the path itself inside [`MAX_DEVICE_COORD`]? Past that there is
///   nothing the rasterizer can do with it. `device_reach` is deliberately
///   NOT folded in here: it is bounded separately by
///   [`MAX_DEVICE_STROKE_REACH`], and adding it would let a large CTM
///   multiply a two-unit line width into a rejection of the whole draw.
fn rasterizable_on(
    path: &tiny_skia::Path,
    transform: tiny_skia::Transform,
    device_reach: f64,
    width: u32,
    height: u32,
) -> bool {
    let Some([x0, y0, x1, y1]) = device_bounds(path, transform) else {
        return false;
    };
    if x1 + device_reach < 0.0
        || y1 + device_reach < 0.0
        || x0 - device_reach > f64::from(width)
        || y0 - device_reach > f64::from(height)
    {
        return false;
    }
    x0.abs().max(x1.abs()) <= MAX_DEVICE_COORD && y0.abs().max(y1.abs()) <= MAX_DEVICE_COORD
}

/// Uniform scale factor `transform` applies, for converting a path-space
/// line width into device units.
fn device_scale(transform: tiny_skia::Transform) -> f64 {
    let det = f64::from(transform.sx) * f64::from(transform.sy) - f64::from(transform.kx) * f64::from(transform.ky);
    det.abs().sqrt()
}

/// How far a stroke's outline reaches from its centerline, in path-space
/// units. tiny_skia strokes in path space before applying the transform and
/// expands the outline by up to `width/2 · miter_limit` at miter joins.
fn stroke_reach(stroke: &tiny_skia::Stroke) -> f64 {
    f64::from(stroke.width.abs()) / 2.0 * f64::from(stroke.miter_limit.max(1.0))
}

/// Narrows a stroke whose outline would reach past
/// [`MAX_DEVICE_STROKE_REACH`], returning `None` when it already fits. A
/// line that wide covers everything the pixmap can show anyway, so the width
/// is capped rather than the stroke dropped: the only pixels this changes
/// are further from the centerline than any pixmap reaches.
fn clamp_stroke_reach(stroke: &tiny_skia::Stroke, transform: tiny_skia::Transform) -> Option<tiny_skia::Stroke> {
    let reach = stroke_reach(stroke) * device_scale(transform);
    if !reach.is_finite() || reach <= MAX_DEVICE_STROKE_REACH {
        return None;
    }
    let mut clamped = stroke.clone();
    clamped.width = (f64::from(stroke.width.abs()) * MAX_DEVICE_STROKE_REACH / reach) as f32;
    Some(clamped)
}

/// Choke point for handing a fill to tiny_skia: skips the draw when it
/// misses the pixmap or its device-space bounds are beyond what the
/// rasterizer can carry. All content-derived fills must route through here
/// (or the mask/stroke siblings) rather than calling tiny_skia directly.
pub(crate) fn guarded_fill_path(
    pixmap: &mut tiny_skia::Pixmap,
    path: &tiny_skia::Path,
    paint: &Paint<'_>,
    fill_rule: tiny_skia::FillRule,
    transform: tiny_skia::Transform,
    clip_mask: Option<&tiny_skia::Mask>,
) {
    // TRACE, not WARN: this chokepoint runs per path draw — tens of
    // thousands of times per page on vector-heavy content — so a WARN here
    // would spam every build. Same rationale applies to the stroke and mask
    // siblings below. ~keep
    if !rasterizable_on(path, transform, 0.0, pixmap.width(), pixmap.height()) {
        tracing::trace!("skipping unrasterizable draw: {:?}", path.bounds());
        return;
    }
    pixmap.fill_path(path, paint, fill_rule, transform, clip_mask);
}

/// Stroke sibling of [`guarded_fill_path`]. A line width whose outline runs
/// past the rasterizer's reach is narrowed to one it can carry rather than
/// costing the whole stroke.
pub(crate) fn guarded_stroke_path(
    pixmap: &mut tiny_skia::Pixmap,
    path: &tiny_skia::Path,
    paint: &Paint<'_>,
    stroke: &tiny_skia::Stroke,
    transform: tiny_skia::Transform,
    clip_mask: Option<&tiny_skia::Mask>,
) {
    let clamped = clamp_stroke_reach(stroke, transform);
    let stroke = clamped.as_ref().unwrap_or(stroke);
    let reach = stroke_reach(stroke) * device_scale(transform);
    if !rasterizable_on(path, transform, reach, pixmap.width(), pixmap.height()) {
        tracing::trace!("skipping unrasterizable stroke: {:?}", path.bounds());
        return;
    }
    pixmap.stroke_path(path, paint, stroke, transform, clip_mask);
}

/// Mask sibling of [`guarded_fill_path`]. A skipped path leaves the mask
/// untouched, which for coverage masks means zero coverage — consistent
/// with the paint itself being skipped.
pub(crate) fn guarded_mask_fill_path(
    mask: &mut tiny_skia::Mask,
    path: &tiny_skia::Path,
    fill_rule: tiny_skia::FillRule,
    anti_alias: bool,
    transform: tiny_skia::Transform,
) {
    if !rasterizable_on(path, transform, 0.0, mask.width(), mask.height()) {
        tracing::trace!("skipping unrasterizable draw: {:?}", path.bounds());
        return;
    }
    mask.fill_path(path, fill_rule, anti_alias, transform);
}

/// Returns `Some(mode)` when the PDF blend mode name is one of the four
/// non-separable modes that tiny_skia cannot express natively. The
/// caller renders the paint into a fresh scratch pixmap with Normal
/// blending, then dispatches per-pixel composition via
/// [`blend_nonsep::compose_in_place`].
pub(crate) fn pdf_blend_mode_is_nonseparable(mode: &str) -> Option<blend_nonsep::NonSeparableBlend> {
    blend_nonsep::NonSeparableBlend::from_name(mode)
}

/// Run `paint` into a fresh scratch pixmap (same dimensions as `dest`)
/// with Normal blending, then per-pixel compose the scratch onto `dest`
/// using the given non-separable mode per ISO 32000-1:2008 §11.3.5.3.
///
/// `paint` is a closure that paints into the supplied scratch pixmap
/// using the rasteriser's normal code path; the closure must NOT set
/// the non-separable blend mode on its paint object (the dispatcher
/// substitutes Normal so the scratch captures only the source
/// contribution).
pub(crate) fn paint_with_nonsep_blend<F>(dest: &mut tiny_skia::Pixmap, mode: blend_nonsep::NonSeparableBlend, paint: F)
where
    F: FnOnce(&mut tiny_skia::Pixmap),
{
    let w = dest.width();
    let h = dest.height();
    let mut scratch = match tiny_skia::Pixmap::new(w, h) {
        Some(p) => p,
        None => {
            // Allocation failed — fall back to direct paint (degraded
            // mode is SourceOver, which is what the legacy dispatch
            // does for non-separable modes). Better than panic. ~keep
            paint(dest);
            return;
        }
    };
    paint(&mut scratch);
    blend_nonsep::compose_in_place(dest.data_mut(), scratch.data(), mode);
}

/// Render a PDF page to an image.
///
/// This is a convenience function that creates a PageRenderer and renders
/// a single page.
///
/// # Arguments
///
/// * `doc` - The PDF document
/// * `page_num` - Zero-based page number
/// * `options` - Rendering options (DPI, format, etc.)
///
/// # Returns
///
/// The rendered image as bytes in the specified format.
pub fn render_page(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    options: &RenderOptions,
) -> Result<RenderedImage> {
    render_page_impl(doc, page_num, options, None, None, false)
        .map(|(image, _, _)| image)
        .map_err(|(error, _)| error)
}

/// Internal Core bridge for admitting the per-page canvas, sidecar planes and PNG allowance.
#[doc(hidden)]
pub fn render_png_page_with_budget(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
) -> Result<RenderedImage> {
    render_png_page_with_dpi_budget(doc, page_num, dpi, dpi, max_working_bytes).map(|(image, _)| image)
}

/// Internal Core bridge for caller-supplied canvas and working-set limits.
#[doc(hidden)]
pub fn render_png_page_with_canvas_limits(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    options: &RenderOptions,
    max_working_bytes: usize,
    max_edge: u32,
    max_pixels: u64,
) -> Result<RenderedImage> {
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi: options.dpi,
    };
    render_page_impl(
        doc,
        page_num,
        options,
        Some(budget),
        Some((max_edge, max_pixels)),
        false,
    )
    .map(|(image, _, _)| image)
    .map_err(|(error, _)| error)
}

/// Internal Core bridge for selecting the highest admitted PNG raster DPI at or above the floor.
#[doc(hidden)]
pub fn render_png_page_with_dpi_budget(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> Result<(RenderedImage, u32)> {
    render_png_page_with_ink_evidence(doc, page_num, dpi, minimum_dpi, max_working_bytes)
        .map(|(image, dpi, _)| (image, dpi))
}

/// A page raster as straight-alpha RGB8, row-major from the top-left, alpha dropped.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rgb8Raster {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// `width * height * 3` bytes.
    pub data: Vec<u8>,
}

/// Internal Core bridge: [`render_png_page_with_dpi_budget`] without the PNG encode. The page is
/// admitted under the same budget, so it renders at the same DPI, and the pixels equal the RGB
/// channels of that PNG decoded to RGB8.
#[cfg(test)]
pub(crate) fn render_rgb8_page_with_dpi_budget(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> Result<(Rgb8Raster, u32)> {
    render_rgb8_page_with_budget_evidence(doc, page_num, dpi, minimum_dpi, max_working_bytes)
        .map(|(raster, dpi, _)| (raster, dpi))
        .map_err(|(error, _)| error)
}

/// Internal Core bridge: [`render_png_page_with_budget_evidence`] without the PNG encode, with the
/// same admission, DPI, Type0 ink-loss flag and source-budget error flag.
#[doc(hidden)]
pub fn render_rgb8_page_with_budget_evidence(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> std::result::Result<(Rgb8Raster, u32, bool), (crate::Error, bool)> {
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi,
    };
    rgb8_of(render_page_impl(
        doc,
        page_num,
        &RenderOptions::with_dpi(dpi).as_raw(),
        Some(budget),
        None,
        false,
    ))
}

/// Internal OCR bridge that may retry a measured source-image budget refusal at a lower page DPI.
#[doc(hidden)]
pub fn render_rgb8_page_with_source_budget_retries(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> std::result::Result<(Rgb8Raster, u32, bool), (crate::Error, bool)> {
    render_rgb8_page_with_source_retry_receipt(doc, page_num, dpi, minimum_dpi, max_working_bytes)
        .map(|receipt| (receipt.raster, receipt.dpi, receipt.type0_ink_loss))
}

/// An OCR render and the provenance of its accepted scale.
#[doc(hidden)]
pub struct OcrRgb8RenderReceipt {
    /// Accepted RGB pixels and dimensions.
    pub raster: Rgb8Raster,
    /// DPI at which the pixels were drawn.
    pub dpi: u32,
    /// True if the renderer could not paint some Type 0 text.
    pub type0_ink_loss: bool,
    /// True if a measured source-image shortfall required a retry.
    pub retried_source_image_budget: bool,
}

/// The bounded OCR render and whether an actual source reservation refusal caused a DPI retry.
#[doc(hidden)]
pub fn render_rgb8_page_with_source_retry_receipt(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> std::result::Result<OcrRgb8RenderReceipt, (crate::Error, bool)> {
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi,
    };
    let mut retried_source_image_budget = false;
    let (raster, dpi, type0_ink_loss) = rgb8_of(render_page_with_retry_receipt(
        doc,
        page_num,
        &RenderOptions::with_dpi(dpi).as_raw(),
        Some(budget),
        None,
        true,
        &mut retried_source_image_budget,
    ))?;
    Ok(OcrRgb8RenderReceipt {
        raster,
        dpi,
        type0_ink_loss,
        retried_source_image_budget,
    })
}

/// Internal Core bridge: [`render_rgb8_page_with_budget_evidence`] with the ink of the page's text
/// left out, for a read that must not see the words the text layer already holds.
#[doc(hidden)]
pub fn render_rgb8_page_without_text_with_budget_evidence(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> std::result::Result<(Rgb8Raster, u32, bool), (crate::Error, bool)> {
    render_rgb8_page_without_text_with_budget_evidence_inner(doc, page_num, dpi, minimum_dpi, max_working_bytes, false)
}

/// Internal OCR bridge that may retry a measured source-image refusal without painting native text.
#[doc(hidden)]
pub fn render_rgb8_page_without_text_with_source_budget_retries(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> std::result::Result<(Rgb8Raster, u32, bool), (crate::Error, bool)> {
    render_rgb8_page_without_text_with_budget_evidence_inner(doc, page_num, dpi, minimum_dpi, max_working_bytes, true)
}

fn render_rgb8_page_without_text_with_budget_evidence_inner(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
    retry_source_image_budget: bool,
) -> std::result::Result<(Rgb8Raster, u32, bool), (crate::Error, bool)> {
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi,
    };
    let _recovery_scope = crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts());
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(dpi).as_raw()).without_text_ink();
    renderer.retry_source_image_budget = retry_source_image_budget;
    let result = renderer.render_page_with_budget(page_num, doc, Some(budget));
    rgb8_of(
        result
            .map(|(image, dpi)| (image, dpi, renderer.type0_ink_loss()))
            .map_err(|error| (error, renderer.reported_source_budget_exceeded)),
    )
}

fn rgb8_of(
    rendered: std::result::Result<(RenderedImage, u32, bool), (crate::Error, bool)>,
) -> std::result::Result<(Rgb8Raster, u32, bool), (crate::Error, bool)> {
    let (image, dpi, type0_ink_loss) = rendered?;
    let raster = Rgb8Raster {
        width: image.width,
        height: image.height,
        data: page_renderer::straight_rgb8_in_place(image.data),
    };
    Ok((raster, dpi, type0_ink_loss))
}

/// Internal Core bridge: an RGB8 page render under a DPI budget that leaves a page JPEG whose
/// working set would exceed the budget unpainted instead of refusing the page, and returns how many
/// images it left out. The budget is the caller's own and every other refusal still fails the page.
#[doc(hidden)]
pub fn render_rgb8_page_omitting_over_budget_images(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> Result<(Rgb8Raster, u32, u32)> {
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi,
    };
    let _recovery_scope = crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts());
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(dpi).as_raw());
    renderer.omit_over_budget_images = true;
    let (image, dpi) = renderer
        .render_page_with_budget(page_num, doc, Some(budget))
        .inspect_err(|error| crate::error::trace_failure("render_page", error))?;
    let raster = Rgb8Raster {
        width: image.width,
        height: image.height,
        data: page_renderer::straight_rgb8_in_place(image.data),
    };
    Ok((raster, dpi, renderer.omitted_images()))
}

/// Internal Core bridge returning whether a Type0 glyph lost ink during this render.
#[doc(hidden)]
pub fn render_png_page_with_ink_evidence(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> Result<(RenderedImage, u32, bool)> {
    render_png_page_with_budget_evidence(doc, page_num, dpi, minimum_dpi, max_working_bytes).map_err(|(error, _)| error)
}

/// Internal Core bridge. The error flag identifies a reported source-image budget excess.
#[doc(hidden)]
pub fn render_png_page_with_budget_evidence(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> std::result::Result<(RenderedImage, u32, bool), (crate::Error, bool)> {
    render_png_page_with_budget_evidence_inner(doc, page_num, dpi, minimum_dpi, max_working_bytes, false)
}

/// Internal OCR bridge that may retry a measured source-image budget refusal at a lower page DPI.
#[doc(hidden)]
pub fn render_png_page_with_source_budget_retries(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
) -> std::result::Result<(RenderedImage, u32, bool), (crate::Error, bool)> {
    render_png_page_with_budget_evidence_inner(doc, page_num, dpi, minimum_dpi, max_working_bytes, true)
}

fn render_png_page_with_budget_evidence_inner(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    minimum_dpi: u32,
    max_working_bytes: usize,
    retry_source_image_budget: bool,
) -> std::result::Result<(RenderedImage, u32, bool), (crate::Error, bool)> {
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi,
    };
    render_page_impl(
        doc,
        page_num,
        &RenderOptions::with_dpi(dpi),
        Some(budget),
        None,
        retry_source_image_budget,
    )
}

/// One page rendered twice at the same size: as drawn, and with every glyph left unpainted.
#[doc(hidden)]
pub struct TextInkRasters {
    pub width: u32,
    pub height: u32,
    /// Row-major luminance of the page as drawn, top-left origin.
    pub drawn: Vec<u8>,
    /// Row-major luminance of the same raster with glyph ink removed.
    pub without_glyphs: Vec<u8>,
}

/// Internal Core bridge. `None` when `cancelled` fired between renders. Where the two rasters differ,
/// glyph paints made the pixel; where `without_glyphs` varies, something other than glyphs did.
#[doc(hidden)]
pub fn render_text_ink_rasters(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
    cancelled: impl Fn() -> bool,
) -> Result<Option<TextInkRasters>> {
    let render = |without_glyphs: bool| {
        render_luminance(
            doc,
            page_num,
            dpi,
            max_working_bytes,
            (!without_glyphs, true, true),
            None,
        )
    };
    if cancelled() {
        return Ok(None);
    }
    let (width, height, drawn) = render(false)?;
    if cancelled() {
        return Ok(None);
    }
    let (without_width, without_height, without_glyphs) = render(true)?;
    if (width, height) != (without_width, without_height) {
        return Err(crate::Error::InvalidOperation(
            "glyph-free render differs in size from the drawn render".to_string(),
        ));
    }
    Ok(Some(TextInkRasters {
        width,
        height,
        drawn,
        without_glyphs,
    }))
}

/// One byte per pixel, set when removing glyph paint changes the rendered color.
#[doc(hidden)]
pub struct MarginTextInkMask {
    pub width: u32,
    pub height: u32,
    pub changed: Vec<u8>,
}

/// Compare full-color pixels for a margin proof, including Type 3 glyph paint.
#[doc(hidden)]
pub fn render_margin_text_ink_rasters(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
    cancelled: impl Fn() -> bool,
) -> Result<Option<MarginTextInkMask>> {
    render_margin_text_ink_rasters_on_background(doc, page_num, dpi, max_working_bytes, None, cancelled)
}

/// Compare full-color outline ink without suppressing Type 3 drawing operations.
#[doc(hidden)]
pub fn render_covered_layer_text_ink_mask(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
    minimum_contrast: u8,
    cancelled: impl Fn() -> bool,
) -> Result<Option<MarginTextInkMask>> {
    render_text_ink_mask(
        doc,
        page_num,
        dpi,
        max_working_bytes,
        TextInkMaskMode::CoveredLayer { minimum_contrast },
        cancelled,
    )
}

/// Internal Core bridge for distinguishing white glyphs on bare paper from covered paint.
/// An alternate background changes only the initial canvas; all PDF paint still runs in order.
#[doc(hidden)]
pub fn render_margin_text_ink_rasters_on_background(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
    background: Option<[f32; 4]>,
    cancelled: impl Fn() -> bool,
) -> Result<Option<MarginTextInkMask>> {
    render_text_ink_mask(
        doc,
        page_num,
        dpi,
        max_working_bytes,
        TextInkMaskMode::Margin { background },
        cancelled,
    )
}

#[derive(Clone, Copy)]
enum TextInkMaskMode {
    CoveredLayer { minimum_contrast: u8 },
    Margin { background: Option<[f32; 4]> },
}

enum DrawnInkPixels {
    Gray { samples: Vec<u8>, minimum_contrast: u8 },
    Rgba(Vec<u8>),
}

fn retain_drawn_ink(rgba: Vec<u8>, max_working_bytes: usize, mode: TextInkMaskMode) -> Result<(DrawnInkPixels, usize)> {
    let pixels = rgba.as_chunks::<4>().0;
    let pixel_count = pixels.len();
    let memory_error = || crate::Error::InvalidOperation("text ink proof exceeds memory budget".to_string());
    let with_mask = max_working_bytes
        .checked_sub(rgba.capacity())
        .and_then(|bytes| bytes.checked_sub(pixel_count))
        .ok_or_else(memory_error)?;
    if let TextInkMaskMode::CoveredLayer { minimum_contrast } = mode
        && pixels.iter().all(|pixel| pixel[0] == pixel[1] && pixel[1] == pixel[2])
    {
        // Equal drawn RGB channels can be stored losslessly in one byte before rendering the bare page.
        let samples: Vec<_> = pixels.iter().map(|pixel| pixel[0]).collect();
        let remaining = max_working_bytes
            .checked_sub(samples.capacity())
            .ok_or_else(memory_error)?;
        // The gray samples become the mask in place.
        return Ok((
            DrawnInkPixels::Gray {
                samples,
                minimum_contrast,
            },
            remaining,
        ));
    }
    Ok((DrawnInkPixels::Rgba(rgba), with_mask))
}

fn rgb_has_contrast(drawn: &[u8], bare: &[u8], minimum_contrast: u8) -> bool {
    drawn
        .iter()
        .zip(bare)
        .any(|(&drawn, &bare)| drawn.abs_diff(bare) >= minimum_contrast)
}

fn render_text_ink_mask(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
    mode: TextInkMaskMode,
    cancelled: impl Fn() -> bool,
) -> Result<Option<MarginTextInkMask>> {
    let render = |without_glyphs: bool, budget: usize| {
        let _scope = crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts());
        let mut options = RenderOptions::with_dpi(dpi).as_raw();
        if let TextInkMaskMode::Margin {
            background: Some(background),
        } = mode
        {
            options.background = Some(background);
        }
        let mut renderer = PageRenderer::new(options);
        if without_glyphs {
            renderer = renderer.without_text_ink();
            if matches!(mode, TextInkMaskMode::Margin { .. }) {
                renderer = renderer.without_type3_ink();
            }
        }
        let budget = page_renderer::PngRenderBudget {
            max_working_bytes: budget,
            minimum_dpi: dpi,
        };
        renderer
            .render_page_with_budget(page_num, doc, Some(budget))
            .map(|(image, _)| image)
    };
    if cancelled() {
        return Ok(None);
    }
    let drawn = render(false, max_working_bytes)?;
    if cancelled() {
        return Ok(None);
    }
    let (width, height) = (drawn.width, drawn.height);
    let pixel_count = drawn.data.len() / 4;
    let (retained, remaining) = retain_drawn_ink(drawn.data, max_working_bytes, mode)?;
    if cancelled() {
        return Ok(None);
    }
    let bare = render(true, remaining)?;
    let (bare_pixels, remainder) = bare.data.as_chunks::<4>();
    if (width, height) != (bare.width, bare.height) || pixel_count != bare_pixels.len() || !remainder.is_empty() {
        return Err(crate::Error::InvalidOperation(
            "glyph-free render differs in size from the drawn render".to_string(),
        ));
    }
    let changed = match retained {
        DrawnInkPixels::Gray {
            mut samples,
            minimum_contrast,
        } => {
            for (drawn, bare) in samples.iter_mut().zip(bare_pixels) {
                *drawn = u8::from(rgb_has_contrast(&[*drawn; 3], &bare[..3], minimum_contrast));
            }
            samples
        }
        DrawnInkPixels::Rgba(rgba) => rgba
            .as_chunks::<4>()
            .0
            .iter()
            .zip(bare_pixels)
            .map(|(drawn, bare)| {
                u8::from(match mode {
                    TextInkMaskMode::CoveredLayer { minimum_contrast } => {
                        rgb_has_contrast(&drawn[..3], &bare[..3], minimum_contrast)
                    }
                    TextInkMaskMode::Margin { .. } => drawn != bare,
                })
            })
            .collect(),
    };
    Ok(Some(MarginTextInkMask { width, height, changed }))
}

/// Compare page content with and without the selected font's outline paint, excluding annotations.
#[doc(hidden)]
pub fn render_font_ink_rasters(
    doc: &crate::document::PdfDocument,
    page: usize,
    dpi: u32,
    max_bytes: usize,
    font: &str,
    cancelled: impl Fn() -> bool,
) -> Result<Option<TextInkRasters>> {
    if cancelled() {
        return Ok(None);
    }
    let (width, height, drawn) = render_luminance(doc, page, dpi, max_bytes, (true, true, false), None)?;
    if cancelled() {
        return Ok(None);
    }
    let (w, h, without_glyphs) = render_luminance(doc, page, dpi, max_bytes, (true, true, false), Some(font))?;
    if (w, h) != (width, height) {
        return Ok(None);
    }
    Ok(Some(TextInkRasters {
        width,
        height,
        drawn,
        without_glyphs,
    }))
}

/// Internal Core bridge: the row-major luminance of a page rendered with every image left unpainted,
/// so its text and vector art stand on blank paper. Returns the width, the height and the pixels.
#[doc(hidden)]
pub fn render_page_without_images(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
) -> Result<(u32, u32, Vec<u8>)> {
    render_luminance(doc, page_num, dpi, max_working_bytes, (true, false, true), None)
}

/// Internal Core bridge for reading a scanned picture without its native glyphs. ~keep
#[doc(hidden)]
pub fn render_page_without_glyphs(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
) -> Result<(u32, u32, Vec<u8>)> {
    render_luminance(doc, page_num, dpi, max_working_bytes, (false, true, true), None)
}

/// Internal Core bridge: [`render_page_without_glyphs`] with every picture left unpainted too.
#[doc(hidden)]
pub fn render_page_without_glyphs_and_images(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
) -> Result<(u32, u32, Vec<u8>)> {
    render_luminance(doc, page_num, dpi, max_working_bytes, (false, false, true), None)
}

/// One raw render of a page reduced to luminance; `(glyphs, images)` says which of the two to paint.
fn render_luminance(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    dpi: u32,
    max_working_bytes: usize,
    (glyphs, images, annotations): (bool, bool, bool),
    suppressed_font: Option<&str>,
) -> Result<(u32, u32, Vec<u8>)> {
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi: dpi,
    };
    let _scope = crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts());
    let mut options = RenderOptions::with_dpi(dpi).as_raw();
    options.render_annotations = annotations;
    let mut renderer = PageRenderer::new(options);
    if !glyphs {
        renderer = renderer.without_text_ink();
    }
    if let Some(font) = suppressed_font {
        renderer = renderer.without_font_ink(font);
    }
    if !images {
        renderer = renderer.without_images();
    }
    luminance_from_renderer(doc, page_num, &mut renderer, budget)
}

/// Render the page, render only the selected image, or omit that image.
/// Both composited views paint annotation appearances without image selection.
/// The isolated image view excludes annotations to measure only the source paint.
/// Image selection requires exactly one matching page-content placement. The caller
/// reconciles that placement before using these views.
#[doc(hidden)]
pub fn render_image_paint_luminance(
    doc: &crate::document::PdfDocument,
    page: usize,
    dpi: u32,
    max_working_bytes: usize,
    image: crate::object::ObjectRef,
    include: Option<bool>,
) -> Result<(u32, u32, Vec<u8>)> {
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi: dpi,
    };
    let _scope = crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts());
    let mut options = RenderOptions::with_dpi(dpi).as_raw();
    options.render_annotations = include != Some(true);
    let mut renderer = PageRenderer::new(options);
    if include == Some(true) {
        renderer = renderer.without_text_ink();
    }
    if let Some(include) = include {
        renderer = renderer.select_image(image, include);
    }
    luminance_from_renderer(doc, page, &mut renderer, budget)
}

fn luminance_from_renderer(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    renderer: &mut PageRenderer,
    budget: page_renderer::PngRenderBudget,
) -> Result<(u32, u32, Vec<u8>)> {
    let (image, _) = renderer.render_page_with_budget(page_num, doc, Some(budget))?;
    let luminance = image
        .data
        .as_chunks::<4>()
        .0
        .iter()
        .map(text_contrast_probe::luminance)
        .collect();
    Ok((image.width, image.height, luminance))
}

/// Check for actual pixel contrast in each glyph region of an audited literal text show.
#[doc(hidden)]
pub fn exact_text_show_has_contrast(
    doc: &crate::document::PdfDocument,
    literal: &[u8],
    glyphs: &[crate::geometry::Rect],
    max_working_bytes: usize,
) -> Result<bool> {
    use text_contrast_probe::{MAX_PROBE_BYTES, MAX_PROBE_PAGE_PIXELS, TextContrastProbe};

    // At 72 DPI the media box dimensions in points bound the verification raster in pixels.
    const PROBE_DPI: u32 = 72;
    let page = doc.get_page_info(0)?;
    let area = page.media_box.width.ceil() * page.media_box.height.ceil();
    let images = doc.page_image_handles(0)?;
    let [image] = images.as_slice() else { return Ok(false) };
    let Some(max_working_bytes) = image
        .contrast_jpeg_filter_reservation()
        .and_then(|reserved| max_working_bytes.checked_sub(reserved))
        .and_then(|remaining| remaining.checked_sub(MAX_PROBE_BYTES))
    else {
        return Ok(false);
    };
    let Some(probe) = TextContrastProbe::new(literal, glyphs) else {
        return Ok(false);
    };
    if !(0.0..=MAX_PROBE_PAGE_PIXELS).contains(&area) {
        return Ok(false);
    }
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(PROBE_DPI));
    renderer.text_contrast_probe = Some(probe);
    let budget = page_renderer::PngRenderBudget {
        max_working_bytes,
        minimum_dpi: PROBE_DPI,
    };
    renderer.render_page_with_budget(0, doc, Some(budget))?;
    Ok(renderer.text_contrast_probe.is_some_and(|probe| probe.visible()))
}

#[cfg(test)]
mod devicen_image_tests;
#[cfg(test)]
mod rgb8_raster_tests;
#[cfg(test)]
mod separation_image_tests;
#[cfg(test)]
mod text_ink_tests;
#[cfg(test)]
mod walk_tests;

fn render_page_impl(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    options: &RenderOptions,
    png_budget: Option<page_renderer::PngRenderBudget>,
    canvas_limits: Option<(u32, u64)>,
    retry_source_image_budget: bool,
) -> std::result::Result<(RenderedImage, u32, bool), (crate::Error, bool)> {
    render_page_with_retry_receipt(
        doc,
        page_num,
        options,
        png_budget,
        canvas_limits,
        retry_source_image_budget,
        &mut false,
    )
}

#[tracing::instrument(name = "pdf.render_page", skip_all, fields(page = page_num, dpi = options.dpi))]
fn render_page_with_retry_receipt(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    options: &RenderOptions,
    png_budget: Option<page_renderer::PngRenderBudget>,
    canvas_limits: Option<(u32, u64)>,
    retry_source_image_budget: bool,
    retried_source_image_budget: &mut bool,
) -> std::result::Result<(RenderedImage, u32, bool), (crate::Error, bool)> {
    // The rasterizer decodes text through the same font paths as extraction, so
    // it needs the document in scope for those recoveries to be counted rather
    // than lost (GH#1547). ~keep
    let _recovery_scope = crate::extractors::recovery_tally::RecoveryScope::enter(doc.recovery_counts());
    let mut renderer = PageRenderer::new(options.clone());
    renderer.canvas_limits = canvas_limits;
    renderer.retry_source_image_budget = retry_source_image_budget;
    let result = renderer.render_page_with_budget(page_num, doc, png_budget);
    *retried_source_image_budget = renderer.retried_source_image_budget;
    if let Err(error) = &result {
        crate::error::trace_failure("render_page", error);
    }
    result
        .map(|(image, dpi)| (image, dpi, renderer.type0_ink_loss()))
        .map_err(|error| (error, renderer.reported_source_budget_exceeded))
}

/// Render a rectangular region of a page. `crop_rect_pt` is in PDF
/// user-space points (origin bottom-left of the page). The crop is
/// applied to the fully-rendered image at the requested DPI.
pub fn render_page_region(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    crop_rect_pt: (f32, f32, f32, f32),
    options: &RenderOptions,
) -> Result<RenderedImage> {
    // Full-page render first — the crop is a post-process on the
    // resulting raster. Wasteful if the crop is tiny, but matches
    // the semantics of every PDF viewer and avoids a parallel
    // clipped-raster code path in tiny-skia. ~keep
    let full = render_page(doc, page_num, options)?;

    let (crop_x_pt, crop_y_pt, crop_w_pt, crop_h_pt) = crop_rect_pt;
    if crop_w_pt <= 0.0 || crop_h_pt <= 0.0 {
        return Err(crate::Error::InvalidPdf(format!("invalid crop rect: {crop_rect_pt:?}")));
    }

    let page_info = doc.get_page_info(page_num)?;
    let page_box = page_render_box(
        &page_info.media_box,
        page_info.crop_box.as_ref().filter(|_| options.honor_crop_box),
    );
    // Map the rect through the same transform as the full raster so a crop box
    // offset and a /Rotate turn place it where the full render drew that content. ~keep
    let scale = options.dpi as f32 / 72.0;
    let corners = {
        let mut points = [
            tiny_skia::Point::from_xy(crop_x_pt, crop_y_pt),
            tiny_skia::Point::from_xy(crop_x_pt + crop_w_pt, crop_y_pt),
            tiny_skia::Point::from_xy(crop_x_pt, crop_y_pt + crop_h_pt),
            tiny_skia::Point::from_xy(crop_x_pt + crop_w_pt, crop_y_pt + crop_h_pt),
        ];
        page_base_transform(&page_box, page_info.rotation, scale).map_points(&mut points);
        points
    };
    let min_x = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
    let min_y = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let max_x = corners.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
    let max_y = corners.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    // Decode, crop, re-encode using the `image` crate (already a dep). ~keep
    let full_img = image::load_from_memory(&full.data)
        .map_err(|e| crate::Error::InvalidPdf(format!("render output decode: {e}")))?;
    // Both endpoints are clipped to the raster, so a region that overhangs an edge keeps only the part
    // inside it and one wholly outside is an error rather than the nearest pixel. ~keep
    let clipped_x0 = min_x.max(0.0);
    let clipped_y0 = min_y.max(0.0);
    let clipped_x1 = max_x.min(full_img.width() as f32);
    let clipped_y1 = max_y.min(full_img.height() as f32);
    if !(clipped_x1 > clipped_x0 && clipped_y1 > clipped_y0) {
        return Err(crate::Error::InvalidPdf(format!(
            "crop rect lies outside the rendered page: {crop_rect_pt:?}"
        )));
    }
    let x = (clipped_x0.round() as u32).min(full_img.width() - 1);
    let y = (clipped_y0.round() as u32).min(full_img.height() - 1);
    let w = ((clipped_x1 - clipped_x0).round().max(1.0) as u32).min(full_img.width() - x);
    let h = ((clipped_y1 - clipped_y0).round().max(1.0) as u32).min(full_img.height() - y);
    let cropped = full_img.crop_imm(x, y, w, h);

    let mut buf = Vec::new();
    match options.format {
        ImageFormat::Jpeg => {
            use image::ImageEncoder;
            let encoder =
                image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, options.jpeg_quality.clamp(1, 100));
            encoder
                .write_image(cropped.as_bytes(), w, h, cropped.color().into())
                .map_err(|e| crate::Error::InvalidPdf(format!("jpeg encode: {e}")))?;
        }
        _ => {
            use image::ImageEncoder;
            use image::codecs::png::{CompressionType, FilterType, PngEncoder};
            PngEncoder::new_with_quality(&mut buf, CompressionType::Fast, FilterType::Sub)
                .write_image(cropped.as_bytes(), w, h, cropped.color().into())
                .map_err(|e| crate::Error::InvalidPdf(format!("png encode: {e}")))?;
        }
    }
    Ok(RenderedImage {
        data: buf,
        width: w,
        height: h,
        format: full.format,
        diagnostics: full.diagnostics,
    })
}

/// Render a page to fit inside a target bounding box (in pixels),
/// preserving aspect ratio. Picks the DPI that makes the larger of
/// the two page dimensions match the smaller bounding-box side.
pub fn render_page_fit(
    doc: &crate::document::PdfDocument,
    page_num: usize,
    fit_w_px: u32,
    fit_h_px: u32,
    options: &RenderOptions,
) -> Result<RenderedImage> {
    if fit_w_px == 0 || fit_h_px == 0 {
        return Err(crate::Error::InvalidPdf("fit width/height must be positive".into()));
    }
    let page_info = doc.get_page_info(page_num)?;
    // `%` is a remainder and preserves sign, so a legal negative /Rotate (e.g. -90,
    // equivalent to 270 per ISO 32000-1 s7.7.3.3 Table 30) matched neither 90 nor
    // 270 below and the page rendered unrotated. rem_euclid normalizes to 0..359,
    // matching get_page_rotation's own `((raw % 360) + 360) % 360` convention. ~keep
    let page_box = page_render_box(
        &page_info.media_box,
        page_info.crop_box.as_ref().filter(|_| options.honor_crop_box),
    );
    let (page_w_pt, page_h_pt) = rotated_page_extent(&page_box, page_info.rotation);
    let (page_w_pt, page_h_pt) = (page_w_pt.max(1.0), page_h_pt.max(1.0));

    // Compute scale as a float ratio to avoid integer-DPI quantization. ~keep
    let scale = (fit_w_px as f32 / page_w_pt).min(fit_h_px as f32 / page_h_pt);
    let mut opts = options.clone();
    opts.scale_override = Some(scale);
    render_page(doc, page_num, &opts)
}
#[cfg(test)]
mod shared_object_tests;
