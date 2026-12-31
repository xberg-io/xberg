//! The work of a render as one sum, counted the same on each machine whatever its load.
//!
//! The weights come from measured renders; the sum is an estimate.

use super::*;

/// The start of a content stream: the page, or one draw of a form, a pattern cell, a mask or a glyph.
const STREAM: u64 = 20_000;
const OPERATOR: u64 = 400;
const PAINT: u64 = 6_000;
/// What a text show costs more than another paint: its font and its state.
const SHOW: u64 = 16_000;
const FILLED_PIXEL: u64 = 5;
/// A filled pixel under a soft mask or a non-separable blend mode.
const BLENDED_PIXEL: u64 = 50;
/// An edge of a path, for each row of pixels that it crosses.
const EDGE_ROW: f64 = 240.0;
/// Sorting an edge into its row, for each other edge there.
const EDGE_SORT: f64 = 1.5;
/// A stroke of a segment or a dash has this many edges.
const STROKE_EDGES: f64 = 4.0;
const MAX_DASHES: f64 = 1_000_000.0;
/// A glyph beside its edges and pixels: its place and its outline.
const GLYPH: u64 = 1_000;
/// A pixel of a canvas of its own: a group, a pattern cell or a soft mask.
const CANVAS_PIXEL: u64 = 25;
const KNOCKOUT_PIXEL: u64 = 50;
/// A pixel of a surface that a knockout group keeps, mixes or compares for one of its paints.
const SURFACE_PIXEL: u64 = 12;
/// A pixel of the colour plane of a page with spot or overprint colour.
const PLANE_PIXEL: u64 = 10;
/// A pixel that a paint under overprint changes: its inks are mixed again.
const OVERPRINT_PIXEL: u64 = 85;
/// A pixel that is compared with its colour before the paint.
const COMPARED_PIXEL: u64 = 5;
/// One copy of a pattern cell.
const TILE: u64 = 2_000;
const TILE_PIXEL: u64 = 25;
/// A pixel of a shading.
const SHADED_PIXEL: u64 = 90;
const PICTURE: u64 = 50_000;
const PICTURE_PIXEL: u64 = 30;
/// What a sample costs more than its codec: in four inks, in another ICC space, and behind a predictor.
const INK_SAMPLE: u64 = 30;
const PROFILE_SAMPLE: u64 = 10;
const PREDICTED_SAMPLE: u64 = 10;
/// A mask is scaled to its picture.
const MASK_SAMPLE: u64 = 15;
/// A painted pixel of a picture that is drawn larger than its samples.
const ENLARGED_PIXEL: u64 = 180;

fn pixels(pixmap: &Pixmap) -> u64 {
    u64::from(pixmap.width()) * u64::from(pixmap.height())
}

fn canvas_size(pixmap: &Pixmap) -> (f32, f32) {
    (pixmap.width() as f32, pixmap.height() as f32)
}

impl PageRenderer {
    /// Starts a render of the page with the work that the document leaves it, and returns that work.
    pub(super) fn take_work_left(&mut self, page: usize, doc: &PdfDocument) -> Option<u64> {
        self.work_left = doc.limits().render_work.as_ref().and_then(|work| work.left(page));
        self.over_work_limit = false;
        self.work_left
    }

    /// Reports the work of all attempts of the render that started with `limit`. Fails when they needed more.
    pub(super) fn report_work(&self, page: usize, doc: &PdfDocument, limit: Option<u64>) -> Result<()> {
        let (Some(limit), Some(left)) = (limit, self.work_left) else {
            return Ok(());
        };
        if let Some(work) = &doc.limits().render_work {
            work.spend(page, limit - left);
        }
        if self.over_work_limit {
            return Err(Error::LimitExceeded {
                limit: "render_work",
                value: limit.saturating_add(1),
                max: limit,
                filter: None,
            });
        }
        Ok(())
    }

    /// Takes `units` from the work that is left. Returns false when they do not fit: the render then
    /// ends at the next operator, and its raster is incomplete.
    pub(super) fn charge_work(&mut self, units: u64) -> bool {
        if let Some(left) = self.work_left {
            let rest = left.checked_sub(units);
            self.over_work_limit |= rest.is_none();
            self.work_left = Some(rest.unwrap_or(0));
        }
        !self.over_work_limit
    }

    pub(super) fn charge_stream(&mut self) {
        self.charge_work(STREAM);
    }

    /// Takes the knockout surface work that the last operator or pass left behind.
    pub(super) fn charge_pending_surface_work(&mut self) -> bool {
        let surfaces = self.knockout_resources.take_surface_work();
        self.charge_work(surfaces.saturating_mul(SURFACE_PIXEL))
    }

    /// Charges `op`, and the surfaces that the operators before it went through in knockout groups.
    pub(super) fn charge_operator(&mut self, op: &Operator) -> bool {
        let paint = if is_text_show_operator(op) {
            PAINT + SHOW
        } else if is_paint_operator(op) {
            PAINT
        } else {
            0
        };
        self.charge_pending_surface_work() && self.charge_work(OPERATOR + paint)
    }

    pub(super) fn charge_path_paint(
        &mut self,
        pixmap: &Pixmap,
        path: &tiny_skia::Path,
        transform: Transform,
        gs: &GraphicsState,
        op: &Operator,
    ) {
        if self.work_left.is_none() {
            return;
        }
        let page = pixels(pixmap);
        let outline = Outline::of(canvas_size(pixmap), path, transform);
        let (mut area, mut edges) = (0, 0.0);
        if !matches!(op, Operator::Stroke | Operator::CloseStroke) {
            area += knockout::path_pixels(pixmap, path, transform, 1.0) as u64;
            edges += outline.fill_work();
        }
        if !matches!(op, Operator::Fill | Operator::FillEvenOdd) {
            let (width, period) = stroke_size(gs, transform);
            area += ((outline.length * width) as u64).min(page);
            edges += outline.stroke_work(width, outline.dashes(period));
        }
        let painted = if is_blended(gs) {
            page + area * BLENDED_PIXEL
        } else {
            area * FILLED_PIXEL
        };
        self.charge_work(painted.saturating_add(edges as u64));
    }

    /// Lets the glyphs of a text run draw from the work that is left, until `charge_glyphs`. Returns the count of
    /// the run around it: a pattern that fills text can hold text.
    pub(super) fn start_glyphs(&self, pixmap: &Pixmap, gs: &GraphicsState, transform: Transform) -> Option<GlyphWork> {
        let work = self.work_left.map(|left| GlyphWork::of(left, pixmap, gs, transform));
        self.text_rasterizer.set_glyph_work(work)
    }

    /// Charges the glyphs that were drawn since `start_glyphs`, and the blend of the pixels around them.
    pub(super) fn charge_glyphs(&mut self, pixmap: &Pixmap, blended: bool, outer: Option<GlyphWork>) {
        let Some(work) = self.text_rasterizer.set_glyph_work(outer) else {
            return;
        };
        self.charge_work(work.used);
        if blended {
            self.charge_work(pixels(pixmap) + work.bounds.map_or(0, rect_pixels) * BLENDED_PIXEL);
        }
    }

    /// A clip makes a mask of the page and fills its path into it.
    pub(super) fn charge_clip(&mut self, pixmap: &Pixmap, st: &OpLoopState<'_>, base_transform: Transform) {
        if self.work_left.is_some()
            && let Some((path, _)) = &st.pending_clip
        {
            let transform = combine_transforms(base_transform, &st.gs_stack.current().ctm);
            self.charge_box_clip(pixmap);
            self.charge_work(Outline::of(canvas_size(pixmap), path, transform).fill_work() as u64);
        }
    }

    /// The clip of a form to its box.
    pub(super) fn charge_box_clip(&mut self, pixmap: &Pixmap) {
        self.charge_work(pixels(pixmap) / 3);
    }

    pub(super) fn charge_canvas(&mut self, width: u32, height: u32, knockout: bool) {
        let pixel = CANVAS_PIXEL + if knockout { KNOCKOUT_PIXEL } else { 0 };
        self.charge_work(u64::from(width) * u64::from(height) * pixel);
    }

    pub(super) fn charge_plane(&mut self, pixmap: &Pixmap) -> bool {
        self.charge_work(pixels(pixmap) * PLANE_PIXEL)
    }

    /// The mix of a paint under overprint, which looked at `compared` pixels and changed `changed` of them. The
    /// coverage of the paint takes the whole page.
    pub(super) fn charge_overprint(&mut self, pixmap: &Pixmap, compared: usize, changed: usize) {
        self.charge_work(pixels(pixmap) + compared as u64 * COMPARED_PIXEL + changed as u64 * OVERPRINT_PIXEL);
    }

    /// The copies of a painted pattern cell, of which `visible` pixels reach the page, and the mask they go through.
    pub(super) fn charge_tiles(&mut self, pixmap: &Pixmap, tiles: u64, visible: u64) -> bool {
        self.charge_box_clip(pixmap);
        self.charge_work(tiles.saturating_mul(TILE + visible * TILE_PIXEL))
    }

    pub(super) fn charge_shading(&mut self, pixmap: &Pixmap) -> bool {
        self.charge_work(pixels(pixmap) * SHADED_PIXEL)
    }

    /// One draw of a picture and its masks. The sizes are the ones that the dictionaries declare, so the charge
    /// comes before the decode.
    pub(super) fn charge_picture(
        &mut self,
        pixmap: &Pixmap,
        transform: Transform,
        doc: &PdfDocument,
        image_and_masks: [Option<&Object>; 3],
    ) -> bool {
        if self.work_left.is_none() {
            return true;
        }
        let painted = f64::from((transform.sx * transform.sy - transform.kx * transform.ky).abs());
        let painted = painted.min(pixels(pixmap) as f64) as u64;
        let mut pictures = image_and_masks
            .into_iter()
            .flatten()
            .map(|image| declared_samples(doc, image, &self.color_spaces));
        let ((width, height), mut samples) = pictures.next().unwrap_or_default();
        samples = pictures.fold(samples, |sum, ((width, height), mask)| {
            let scaled = width.saturating_mul(height).saturating_mul(MASK_SAMPLE);
            sum.saturating_add(mask).saturating_add(scaled)
        });
        let (across, up) = transform.get_scale();
        let pixel = if across >= width as f32 || up >= height as f32 {
            ENLARGED_PIXEL
        } else {
            PICTURE_PIXEL
        };
        self.charge_work(samples.saturating_add(PICTURE + painted * pixel))
    }
}

/// The work of the glyphs of one text run, counted where they are drawn: at most `limit`.
pub(in crate::rendering) struct GlyphWork {
    limit: u64,
    used: u64,
    size: (f32, f32),
    fills: bool,
    /// The width and the dash period of a stroke, in pixels.
    stroke: Option<(f64, f64)>,
    bounds: Option<tiny_skia::Rect>,
}

impl GlyphWork {
    fn of(limit: u64, pixmap: &Pixmap, gs: &GraphicsState, transform: Transform) -> Self {
        Self {
            limit,
            used: 0,
            size: (pixmap.width() as f32, pixmap.height() as f32),
            fills: gs.render_mode != 1 && gs.render_mode != 5,
            stroke: matches!(gs.render_mode, 1 | 2 | 5 | 6).then(|| stroke_size(gs, transform)),
            bounds: None,
        }
    }

    /// Takes the work of one glyph. Returns false when it does not fit: the glyph is then not drawn.
    pub(in crate::rendering) fn take(&mut self, path: &tiny_skia::Path, transform: Transform) -> bool {
        let outline = Outline::of(self.size, path, transform);
        let mut edges = if self.fills { outline.fill_work() } else { 0.0 };
        if let Some((width, period)) = self.stroke {
            edges += outline.stroke_work(width, outline.dashes(period));
        }
        let page = tiny_skia::Rect::from_xywh(0.0, 0.0, self.size.0, self.size.1);
        let painted = path
            .bounds()
            .transform(transform)
            .and_then(|bounds| bounds.intersect(&page?));
        if let Some(painted) = painted {
            self.bounds = Some(self.bounds.map_or(painted, |bounds| joined(bounds, painted)));
        }
        let area = painted.map_or(0, rect_pixels);
        let cost = GLYPH
            .saturating_add(area.saturating_mul(FILLED_PIXEL))
            .saturating_add(edges as u64);
        self.used = self.used.saturating_add(cost);
        self.used <= self.limit
    }
}

fn rect_pixels(rect: tiny_skia::Rect) -> u64 {
    (f64::from(rect.width()) * f64::from(rect.height())) as u64
}

fn joined(a: tiny_skia::Rect, b: tiny_skia::Rect) -> tiny_skia::Rect {
    let (left, top) = (a.left().min(b.left()), a.top().min(b.top()));
    let (right, bottom) = (a.right().max(b.right()), a.bottom().max(b.bottom()));
    tiny_skia::Rect::from_ltrb(left, top, right, bottom).unwrap_or(a)
}

/// The width of a stroke and the length of its dash pattern, in pixels.
fn stroke_size(gs: &GraphicsState, transform: Transform) -> (f64, f64) {
    let scale = f64::from(transform.sx.hypot(transform.ky).max(transform.kx.hypot(transform.sy)));
    let width = (f64::from(gs.line_width.abs()) * scale).max(1.0);
    let period = gs.dash_pattern.0.iter().map(|&dash| f64::from(dash) * scale).sum();
    (width, period)
}

pub(super) fn is_blended(gs: &GraphicsState) -> bool {
    gs.smask.is_some() || crate::rendering::pdf_blend_mode_is_nonseparable(&gs.blend_mode).is_some()
}

/// The size of a path on the canvas, in pixels. A curve counts as the lines through its control points.
struct Outline {
    segments: f64,
    length: f64,
    /// The rows that its segments cross, summed.
    rise: f64,
    height: f64,
}

impl Outline {
    fn of((width, height): (f32, f32), path: &tiny_skia::Path, transform: Transform) -> Self {
        let mut points = path.points().iter().map(|point| {
            let mut point = *point;
            transform.map_point(&mut point);
            (point.x.clamp(0.0, width), point.y.clamp(0.0, height))
        });
        let (mut length, mut rise) = (0.0, 0.0);
        let mut last = points.next().unwrap_or_default();
        let (mut top, mut bottom) = (last.1, last.1);
        for point in points {
            let (across, up) = (point.0 - last.0, point.1 - last.1);
            length += f64::from(across.hypot(up));
            rise += f64::from(up.abs());
            (top, bottom) = (top.min(point.1), bottom.max(point.1));
            last = point;
        }
        Self {
            segments: path.len() as f64,
            length,
            rise,
            height: f64::from(bottom - top),
        }
    }

    fn dashes(&self, period: f64) -> f64 {
        if period > 0.0 {
            (self.length / period).min(MAX_DASHES)
        } else {
            0.0
        }
    }

    fn fill_work(&self) -> f64 {
        edge_work(self.segments, self.rise + self.segments.min(self.rise), self.height)
    }

    fn stroke_work(&self, width: f64, dashes: f64) -> f64 {
        let edges = STROKE_EDGES * (self.segments + dashes);
        edge_work(edges, 2.0 * self.rise + edges * width, self.height + width)
    }
}

/// `edges` edges that cross `rows` rows together, on a height of `height` rows.
fn edge_work(edges: f64, rows: f64, height: f64) -> f64 {
    rows * EDGE_ROW + edges * rows / (height + 1.0) * EDGE_SORT
}

/// The width and height that `image` declares, and what its samples cost to decode. All zero when it is no stream.
fn declared_samples(doc: &PdfDocument, image: &Object, color_spaces: &HashMap<String, Object>) -> ((u64, u64), u64) {
    let image = doc.resolve_object(image).ok();
    let Some(dict) = image.as_ref().and_then(Object::as_dict) else {
        return Default::default();
    };
    let value = |key: &str| dict.get(key).and_then(|value| doc.resolve_object(value).ok());
    let number = |key: &str| {
        value(key)
            .and_then(|value| value.as_integer())
            .and_then(|value| u64::try_from(value).ok())
            .unwrap_or(0)
    };
    let filter = value("Filter");
    let codec = match &filter {
        Some(Object::Array(filters)) => filters.last().and_then(Object::as_name),
        Some(filter) => filter.as_name(),
        None => None,
    };
    let stencil = matches!(value("ImageMask"), Some(Object::Boolean(true)));
    let codec = match codec {
        Some("JPXDecode") => 100,
        Some("DCTDecode" | "JBIG2Decode") => 10,
        _ if stencil => 10,
        _ => 5,
    };
    let parameters = match value("DecodeParms") {
        Some(Object::Array(all)) => all.last().and_then(|last| doc.resolve_object(last).ok()),
        parameters => parameters,
    };
    let predicted = parameters
        .as_ref()
        .and_then(|parameters| parameters.as_dict()?.get("Predictor")?.as_integer())
        .is_some_and(|predictor| predictor > 1);
    let space = value("ColorSpace").map_or(0, |space| {
        let resolved = space
            .as_name()
            .and_then(|name| color_spaces.get(name))
            .unwrap_or(&space);
        space_work(doc, resolved)
    });
    let sample = codec + space + if predicted { PREDICTED_SAMPLE } else { 0 };
    let (width, height) = (number("Width"), number("Height"));
    ((width, height), width.saturating_mul(height).saturating_mul(sample))
}

/// What the colour space of a picture adds to each sample.
fn space_work(doc: &PdfDocument, space: &Object) -> u64 {
    let direct = match space.as_array().map(Vec::as_slice) {
        Some([name]) => name,
        _ => space,
    };
    if direct.as_name() == Some("DeviceCMYK") {
        return INK_SAMPLE;
    }
    let Some([family, profile, ..]) = space.as_array().map(Vec::as_slice) else {
        return 0;
    };
    if family.as_name() != Some("ICCBased") {
        return 0;
    }
    let components = doc
        .resolve_object(profile)
        .ok()
        .and_then(|profile| profile.as_dict()?.get("N")?.as_integer());
    if components == Some(4) {
        INK_SAMPLE
    } else {
        PROFILE_SAMPLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glyph_work_saturates_before_the_remaining_budget_is_checked() {
        let outline = tiny_skia::PathBuilder::from_rect(tiny_skia::Rect::from_xywh(1.0, 1.0, 2.0, 2.0).unwrap());
        let mut work = GlyphWork {
            limit: u64::MAX - 1,
            used: 0,
            size: (8.0, 8.0),
            fills: false,
            stroke: Some((f64::from(f32::MAX), 0.0)),
            bounds: None,
        };

        assert!(!work.take(&outline, Transform::identity()));
        assert_eq!(work.used, u64::MAX);
    }
}
