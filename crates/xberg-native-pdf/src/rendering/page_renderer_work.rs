//! The work of a render as one sum, counted the same on each machine whatever its load.
//!
//! The weights come from measured renders; the sum is an estimate.

use super::*;

/// The start of a content stream: the page, or one draw of a form, a pattern cell, a mask or a glyph.
const STREAM: u64 = 20_000;
const OPERATOR: u64 = 400;
const PAINT: u64 = 6_000;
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
/// A pixel of a canvas of its own: a group, a pattern cell or a soft mask.
const CANVAS_PIXEL: u64 = 25;
const KNOCKOUT_PIXEL: u64 = 50;
/// A pixel of the colour plane of a page with spot or overprint colour.
const PLANE_PIXEL: u64 = 10;
/// A pixel of a shading.
const SHADED_PIXEL: u64 = 65;
const PICTURE: u64 = 50_000;
const PICTURE_PIXEL: u64 = 30;
/// A painted pixel of a picture that is drawn larger than its samples.
const ENLARGED_PIXEL: u64 = 430;

fn pixels(pixmap: &Pixmap) -> u64 {
    u64::from(pixmap.width()) * u64::from(pixmap.height())
}

impl PageRenderer {
    /// Starts a render of the page with the work that the document leaves it, and returns that work.
    pub(super) fn take_work_left(&mut self, page: usize, doc: &PdfDocument) -> Option<u64> {
        if let Some(work) = &doc.limits().render_work {
            self.work_left = work.left(page);
            self.over_work_limit = false;
        }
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

    pub(super) fn charge_operator(&mut self, op: &Operator) -> bool {
        self.charge_work(OPERATOR + if is_paint_operator(op) { PAINT } else { 0 })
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
        let outline = Outline::of(pixmap, path, transform);
        let (mut area, mut edges) = (0, 0.0);
        if !matches!(op, Operator::Stroke | Operator::CloseStroke) {
            area += knockout::path_pixels(pixmap, path, transform, 1.0) as u64;
            edges += outline.fill_work();
        }
        if !matches!(op, Operator::Fill | Operator::FillEvenOdd) {
            let scale = f64::from(transform.sx.hypot(transform.ky).max(transform.kx.hypot(transform.sy)));
            let width = (f64::from(gs.line_width.abs()) * scale).max(1.0);
            let period: f64 = gs.dash_pattern.0.iter().map(|&dash| f64::from(dash) * scale).sum();
            let dashes = if period > 0.0 {
                (outline.length / period).min(MAX_DASHES)
            } else {
                0.0
            };
            area += ((outline.length * width) as u64).min(page);
            edges += outline.stroke_work(width, dashes);
        }
        let blended = gs.smask.is_some() || crate::rendering::pdf_blend_mode_is_nonseparable(&gs.blend_mode).is_some();
        let painted = if blended {
            page + area * BLENDED_PIXEL
        } else {
            area * FILLED_PIXEL
        };
        self.charge_work(painted.saturating_add(edges as u64));
    }

    /// A clip makes a mask of the page and fills its path into it.
    pub(super) fn charge_clip(&mut self, pixmap: &Pixmap, st: &OpLoopState<'_>, base_transform: Transform) {
        if self.work_left.is_some()
            && let Some((path, _)) = &st.pending_clip
        {
            let transform = combine_transforms(base_transform, &st.gs_stack.current().ctm);
            self.charge_box_clip(pixmap);
            self.charge_work(Outline::of(pixmap, path, transform).fill_work() as u64);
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
            .map(|image| declared_samples(doc, image));
        let ((width, height), mut samples) = pictures.next().unwrap_or_default();
        samples = pictures.fold(samples, |sum, (_, mask)| sum.saturating_add(mask));
        let (across, up) = transform.get_scale();
        let pixel = if across >= width as f32 || up >= height as f32 {
            ENLARGED_PIXEL
        } else {
            PICTURE_PIXEL
        };
        self.charge_work(samples.saturating_add(PICTURE + painted * pixel))
    }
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
    fn of(pixmap: &Pixmap, path: &tiny_skia::Path, transform: Transform) -> Self {
        let (width, height) = (pixmap.width() as f32, pixmap.height() as f32);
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
fn declared_samples(doc: &PdfDocument, image: &Object) -> ((u64, u64), u64) {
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
    let sample = match codec {
        Some("JPXDecode") => 100,
        Some("DCTDecode") => 10,
        Some("CCITTFaxDecode" | "JBIG2Decode") => 5,
        _ => 5,
    };
    let (width, height) = (number("Width"), number("Height"));
    ((width, height), width.saturating_mul(height).saturating_mul(sample))
}
