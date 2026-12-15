use super::region_snapshot::{PixelRect, RgbaSnapshot, mask_coverage_bounds};
use super::{PageRenderer, is_paint_operator};
use crate::content::GraphicsState;
use crate::content::operators::Operator;
use crate::document::PdfDocument;
use crate::error::{Error, Result};
use crate::object::{Object, ObjectRef};
use std::collections::{HashMap, HashSet};
use tiny_skia::{PathBuilder, Pixmap, Transform};

/// RGBA-sized snapshots a paint workspace holds when the page has a sidecar.
pub(super) const SIDECAR_SNAPSHOT_COPIES: usize = 2;
/// Coverage bytes per pixel of a fill.
const FILL_COVERAGE_BYTES: usize = 1;
/// Coverage bytes per pixel of a stroke, text show, inline image or shading.
const STROKE_COVERAGE_BYTES: usize = 5;
/// Coverage bytes per pixel of a fill-and-stroke paint, the largest.
const FILL_STROKE_COVERAGE_BYTES: usize = 6;
/// Whether a resolved `/Group` dictionary is a transparency group with `/K true`; pages and forms share it.
pub(super) fn group_is_knockout(group: &Object) -> bool {
    group.as_dict().is_some_and(|group| {
        group.get("S").and_then(Object::as_name) == Some("Transparency")
            && matches!(group.get("K"), Some(Object::Boolean(true)))
    })
}

pub(super) fn page_is_knockout(doc: &PdfDocument, page_num: usize) -> bool {
    let resolved = (|| {
        let page = doc.get_page(page_num)?;
        page.as_dict()
            .and_then(|dict| dict.get("Group"))
            .map(|group| doc.resolve_object(group))
            .transpose()
    })();
    match resolved {
        Ok(group) => group.as_ref().is_some_and(group_is_knockout),
        Err(error) => {
            tracing::warn!(
                error_code = error.telemetry_code(),
                error_offset = ?error.telemetry_offset(),
                "ignoring malformed optional page transparency group"
            );
            false
        }
    }
}

#[derive(Clone)]
pub(super) struct KnockoutShape {
    dimensions: (u32, u32),
    coverage: Vec<u8>,
    spots: HashMap<usize, Vec<u8>>,
}

impl KnockoutShape {
    pub(super) fn new(width: u32, height: u32) -> Self {
        Self {
            dimensions: (width, height),
            spots: HashMap::new(),
            coverage: vec![0; width as usize * height as usize],
        }
    }

    pub(super) fn allocation_bytes(&self) -> Option<usize> {
        super::knockout_resources::shape_bytes(self.coverage.len(), self.spots.len())
    }

    fn clear(&mut self) {
        self.coverage.fill(0);
        for coverage in self.spots.values_mut() {
            coverage.fill(0);
        }
    }

    pub(super) fn clip(&mut self, mask: &tiny_skia::Mask) {
        for coverage in std::iter::once(&mut self.coverage).chain(self.spots.values_mut()) {
            for (value, mask) in coverage.iter_mut().zip(mask.data()) {
                *value = ((u32::from(*value) * u32::from(*mask) + 127) / 255) as u8;
            }
        }
    }

    pub(super) fn include(&mut self, coverage: &[u8]) {
        union_coverage(&mut self.coverage, coverage);
    }

    fn include_spot(&mut self, index: usize, coverage: &[u8]) {
        let destination = self.spots.entry(index).or_insert_with(|| vec![0; coverage.len()]);
        union_coverage(destination, coverage);
    }

    pub(super) fn include_shape(&mut self, source: &Self) {
        self.include(&source.coverage);
        for (index, coverage) in &source.spots {
            self.include_spot(*index, coverage);
        }
    }
}

fn union_coverage(destination: &mut [u8], source: &[u8]) {
    for (destination, source) in destination.iter_mut().zip(source) {
        *destination = (255 - ((255 - u32::from(*destination)) * (255 - u32::from(*source)) + 127) / 255) as u8;
    }
}

pub(super) struct PatternShape {
    cell: Pixmap,
    pub(super) page: Pixmap,
    average: f32,
}

impl PatternShape {
    pub(super) fn new(shape: KnockoutShape, width: u32, height: u32) -> Result<Self> {
        let (cw, ch) = shape.dimensions;
        let mut cell = Pixmap::new(cw, ch).ok_or_else(|| Error::InvalidPdf("pattern shape alloc failed".into()))?;
        for (pixel, coverage) in cell.data_mut().as_chunks_mut::<4>().0.iter_mut().zip(&shape.coverage) {
            pixel.fill(*coverage);
        }
        let average = shape.coverage.iter().map(|value| f32::from(*value)).sum::<f32>() / shape.coverage.len() as f32;
        let page = Pixmap::new(width, height).ok_or_else(|| Error::InvalidPdf("pattern shape alloc failed".into()))?;
        Ok(Self { cell, page, average })
    }

    pub(super) fn paint_tile(&mut self, transform: Transform, mask: &tiny_skia::Mask) {
        self.page.draw_pixmap(
            0,
            0,
            self.cell.as_ref(),
            &tiny_skia::PixmapPaint::default(),
            transform,
            Some(mask),
        );
    }
}

pub(super) struct KnockoutBackdrop {
    rgba: RgbaSnapshot,
    cmyk: Option<Vec<u8>>,
    spots: Option<Vec<u8>>,
}

impl KnockoutBackdrop {
    /// Holds the pixels inside `bounds`, which must contain every pixel the group's paints can
    /// reach; `None` holds none, for a group whose clip admits no pixel.
    pub(super) fn capture(renderer: &PageRenderer, pixmap: &Pixmap, bounds: Option<PixelRect>) -> Self {
        Self {
            rgba: renderer.group_snapshot(pixmap, bounds),
            cmyk: renderer.cmyk_sidecar.as_ref().map(|sidecar| sidecar.cmyk().to_vec()),
            spots: renderer
                .cmyk_sidecar
                .as_ref()
                .map(|sidecar| sidecar.spot_state().to_vec()),
        }
    }

    pub(super) fn restore(&self, renderer: &mut PageRenderer, pixmap: &mut Pixmap) {
        self.rgba.restore(pixmap);
        if let Some(sidecar) = renderer.cmyk_sidecar.as_mut() {
            if let Some(cmyk) = &self.cmyk {
                sidecar.restore_cmyk(cmyk);
            }
            if let Some(spots) = &self.spots {
                sidecar.restore_spot_state(spots);
            }
        }
    }

    fn merge(&mut self, renderer: &PageRenderer, scratch: &Pixmap, backdrop: &Self, shape: &KnockoutShape) {
        // Outside the held rectangle no paint reached: scratch, accumulator and backdrop agree
        // there, so the merge would leave those pixels as they are.
        for ((first, accumulator), (_, initial)) in self.rgba.rows_mut().zip(backdrop.rgba.rows()) {
            let pixels = accumulator.len() / 4;
            merge_lanes(
                accumulator,
                &scratch.data()[first * 4..(first + pixels) * 4],
                initial,
                &shape.coverage[first..first + pixels],
                true,
            );
        }
        if let Some(sidecar) = &renderer.cmyk_sidecar {
            if let (Some(accumulator), Some(initial)) = (&mut self.cmyk, &backdrop.cmyk) {
                merge_lanes(accumulator, sidecar.cmyk(), initial, &shape.coverage, true);
            }
            if let (Some(accumulator), Some(initial)) = (&mut self.spots, &backdrop.spots) {
                let pixels = shape.coverage.len();
                let lanes = sidecar.spot_names().len();
                for (index, coverage) in &shape.spots {
                    for plane in (*index..accumulator.len() / pixels).step_by(lanes) {
                        let range = plane * pixels..(plane + 1) * pixels;
                        merge_lanes(
                            &mut accumulator[range.clone()],
                            &sidecar.spot_state()[range.clone()],
                            &initial[range],
                            coverage,
                            false,
                        );
                    }
                }
            }
        }
    }
}

fn merge_lanes(accumulator: &mut [u8], scratch: &[u8], initial: &[u8], shape: &[u8], interleaved: bool) {
    for (index, ((accumulator, scratch), initial)) in accumulator.iter_mut().zip(scratch).zip(initial).enumerate() {
        let pixel = if interleaved { index / 4 } else { index % shape.len() };
        // Scratch already includes fractional shape: ISO 32000-1 §11.4.6.2 gives
        // S + (1-f)·(A-B), rather than applying shape a second time. ~keep
        let retained = (1.0 - f32::from(shape[pixel]) / 255.0) * (f32::from(*accumulator) - f32::from(*initial));
        *accumulator = (f32::from(*scratch) + retained).round().clamp(0.0, 255.0) as u8;
    }
}

pub(super) struct KnockoutGroup {
    backdrop: KnockoutBackdrop,
    accumulator: KnockoutBackdrop,
    shape: KnockoutShape,
    pending_paint: bool,
}

impl KnockoutGroup {
    /// `clip` is the clip the group's operators start from; every paint in the group is confined
    /// to it, so the backdrops hold only the pixels it covers.
    fn new(renderer: &PageRenderer, pixmap: &Pixmap, clip: Option<&tiny_skia::Mask>) -> Self {
        let full = PixelRect::full(pixmap.width() as usize, pixmap.height() as usize);
        let bounds = clip
            .filter(|clip| (clip.width(), clip.height()) == (pixmap.width(), pixmap.height()))
            .map_or(Some(full), mask_coverage_bounds);
        Self {
            backdrop: KnockoutBackdrop::capture(renderer, pixmap, bounds),
            accumulator: KnockoutBackdrop::capture(renderer, pixmap, bounds),
            shape: KnockoutShape::new(pixmap.width(), pixmap.height()),
            pending_paint: false,
        }
    }

    pub(super) fn before_operator(&mut self, renderer: &mut PageRenderer, pixmap: &mut Pixmap, operator: &Operator) {
        self.finish_paint(renderer, pixmap);
        if !is_paint_operator(operator) {
            return;
        }
        self.backdrop.restore(renderer, pixmap);
        if let Some(shape) = renderer.knockout_shape.as_mut() {
            shape.clear();
        } else {
            renderer.knockout_shape = Some(KnockoutShape::new(pixmap.width(), pixmap.height()));
        }
        self.pending_paint = true;
    }

    pub(super) fn finish_paint(&mut self, renderer: &PageRenderer, pixmap: &Pixmap) {
        if self.pending_paint {
            if let Some(shape) = renderer.knockout_shape.as_ref() {
                self.accumulator.merge(renderer, pixmap, &self.backdrop, shape);
                self.shape.include_shape(shape);
            }
            self.pending_paint = false;
        }
    }
}

/// Adds one path-construction operator to `path` with the same builder calls as the operator loop of
/// the page renderer, so that `finish` judges the path as it does there. A change to those calls in
/// the renderer needs the same change here. Any other operator leaves `path` as it is.
fn extend_path(path: &mut PathBuilder, op: &Operator) {
    match op {
        Operator::MoveTo { x, y } => path.move_to(*x, *y),
        Operator::LineTo { x, y } => path.line_to(*x, *y),
        Operator::CurveTo { x1, y1, x2, y2, x3, y3 } => path.cubic_to(*x1, *y1, *x2, *y2, *x3, *y3),
        Operator::CurveToV { x2, y2, x3, y3 } => {
            if let Some(last) = path.last_point() {
                path.cubic_to(last.x, last.y, *x2, *y2, *x3, *y3);
            }
        }
        Operator::CurveToY { x1, y1, x3, y3 } => path.cubic_to(*x1, *y1, *x3, *y3, *x3, *y3),
        Operator::Rectangle { x, y, width, height } => {
            // Normalize negative width/height per PDF spec:
            // re with negative dimensions means the rect extends in the opposite direction
            // ~keep
            let (nx, nw) = if *width < 0.0 {
                (x + width, -width)
            } else {
                (*x, *width)
            };
            let (ny, nh) = if *height < 0.0 {
                (y + height, -height)
            } else {
                (*y, *height)
            };
            if let Some(rect) = tiny_skia::Rect::from_xywh(nx, ny, nw, nh) {
                path.push_rect(rect);
            }
        }
        Operator::ClosePath => path.close(),
        _ => {}
    }
}

pub(super) fn is_path_paint(op: &Operator) -> bool {
    matches!(
        op,
        Operator::Fill
            | Operator::FillEvenOdd
            | Operator::Stroke
            | Operator::CloseStroke
            | Operator::FillStroke
            | Operator::FillStrokeEvenOdd
            | Operator::CloseFillStroke
            | Operator::CloseFillStrokeEvenOdd
    )
}

/// Whether `font` resolves in the resources to a font that is not Type 3: a Type 3 glyph is a
/// content stream and never reaches the text coverage raster.
fn font_is_not_type3(doc: &PdfDocument, resources: &Object, font: &str) -> bool {
    let Some(fonts) = resources
        .as_dict()
        .and_then(|resources| resources.get("Font"))
        .and_then(|fonts| doc.resolve_object(fonts).ok())
    else {
        return false;
    };
    fonts
        .as_dict()
        .and_then(|fonts| fonts.get(font))
        .and_then(|font| doc.resolve_object(font).ok())
        .and_then(|font| {
            font.as_dict()
                .map(|font| font.get("Subtype").and_then(Object::as_name) != Some("Type3"))
        })
        .unwrap_or(false)
}

/// Whether the `/Font` of the ExtGState `name` selects a Type 3 font; `None` when the state
/// selects no font the renderer can load, which leaves the font in force as it is.
fn ext_g_state_font_is_type3(doc: &PdfDocument, resources: &Object, name: &str) -> Option<bool> {
    let states = resources
        .as_dict()
        .and_then(|resources| resources.get("ExtGState"))
        .and_then(|states| doc.resolve_object(states).ok())?;
    let state = states.as_dict()?.get(name)?;
    let font = crate::rendering::ext_gstate::parse_ext_g_state_inner(state, doc)
        .ok()?
        .font?;
    font_selection_is_type3(doc.get_or_load_font_for_rendering(&font.reference))
}

/// [`ext_g_state_font_is_type3`] for a font that did or did not load: a font that does not load
/// leaves the one in force, as the renderer keeps it, so it classifies nothing.
fn font_selection_is_type3(loaded: crate::error::Result<std::sync::Arc<crate::fonts::FontInfo>>) -> Option<bool> {
    loaded.ok().map(|info| info.subtype == "Type3")
}

/// Form nesting past which a knockout group is taken to show Type 3 text.
const TYPE3_SCAN_DEPTH: u32 = 16;
/// Forms a single scan may decode before it gives up and takes the group to show Type 3 text.
const TYPE3_SCAN_FORM_BUDGET: usize = 256;

/// The font in force at a point of a stream: its resource name, which a child form resolves through
/// its own `/Resources` when it defines that name, and whether the font the name resolved to is Type 3.
#[derive(Clone, PartialEq, Eq, Hash)]
struct FontInForce {
    name: Option<String>,
    type3: bool,
}

/// Whether `resources` has a `/Font` entry called `font`.
fn font_is_defined(doc: &PdfDocument, resources: &Object, font: &str) -> bool {
    resources
        .as_dict()
        .and_then(|resources| resources.get("Font"))
        .and_then(|fonts| doc.resolve_object(fonts).ok())
        .is_some_and(|fonts| fonts.as_dict().is_some_and(|fonts| fonts.get(font).is_some()))
}

/// State shared by one Type 3 scan: the verdict per form (keyed by the font in force on entry) so a
/// form reachable along many paths is decoded once, and the decodes left before the scan gives up.
struct Type3Scan {
    verdicts: HashMap<(ObjectRef, FontInForce), bool>,
    budget: usize,
    decodes: usize,
}

impl Type3Scan {
    fn new(budget: usize) -> Self {
        Self {
            verdicts: HashMap::new(),
            budget,
            decodes: 0,
        }
    }
}

/// Whether `operators`, or a form XObject they paint, may show text in a Type 3 font. A show
/// before any `Tf` uses the font in force where the stream starts, Type 3 when `inherited` is
/// true; a font, form, nesting depth or scan budget that cannot be resolved counts as Type 3.
fn may_show_type3_text(doc: &PdfDocument, operators: &[Operator], resources: &Object, inherited: bool) -> bool {
    let font = FontInForce {
        name: None,
        type3: inherited,
    };
    scan_type3_text(
        doc,
        operators,
        resources,
        &font,
        0,
        &mut Type3Scan::new(TYPE3_SCAN_FORM_BUDGET),
    )
}

fn scan_type3_text(
    doc: &PdfDocument,
    operators: &[Operator],
    resources: &Object,
    inherited: &FontInForce,
    depth: u32,
    scan: &mut Type3Scan,
) -> bool {
    if depth > TYPE3_SCAN_DEPTH {
        return true;
    }
    let mut font = inherited.clone();
    let mut saved = Vec::new();
    for operator in operators {
        match operator {
            Operator::SaveState => saved.push(font.clone()),
            Operator::RestoreState => {
                font = saved.pop().unwrap_or(FontInForce {
                    name: None,
                    type3: true,
                });
            }
            Operator::Tf { font: name, .. } => {
                font = FontInForce {
                    name: Some(name.clone()),
                    type3: !font_is_not_type3(doc, resources, name),
                };
            }
            Operator::SetExtGState { dict_name } => {
                if let Some(type3) = ext_g_state_font_is_type3(doc, resources, dict_name) {
                    font = FontInForce { name: None, type3 };
                }
            }
            Operator::Do { name } => {
                if scan_form_type3_text(doc, name, resources, &font, depth, scan) {
                    return true;
                }
            }
            operator if font.type3 && super::is_text_show_operator(operator) => return true,
            _ => {}
        }
    }
    false
}

/// [`scan_type3_text`] for the XObject `name` paints: false for anything but a form.
fn scan_form_type3_text(
    doc: &PdfDocument,
    name: &str,
    resources: &Object,
    inherited: &FontInForce,
    depth: u32,
    scan: &mut Type3Scan,
) -> bool {
    let Ok(found) = PageRenderer::named_xobject(name, resources, doc) else {
        return true;
    };
    let Some((xobject, reference)) = found else {
        return false;
    };
    let Object::Stream { dict, .. } = &*xobject else {
        return false;
    };
    if dict.get("Subtype").and_then(Object::as_name) != Some("Form") {
        return false;
    }
    // A form without its own /Resources reads the caller's, so its verdict is not a function of
    // the form alone and is not memoized.
    let own_resources = dict.get("Resources");
    let memo_key = reference
        .filter(|_| own_resources.is_some())
        .map(|reference| (reference, inherited.clone()));
    if let Some(verdict) = memo_key.as_ref().and_then(|key| scan.verdicts.get(key)) {
        return *verdict;
    }
    if scan.decodes >= scan.budget {
        return true;
    }
    scan.decodes += 1;
    let data = match reference {
        Some(reference) => doc.decode_stream_with_encryption(&xobject, reference),
        None => xobject.decode_stream_data(),
    };
    let Some(operators) = data
        .ok()
        .and_then(|data| crate::content::parser::parse_content_stream(&data).ok())
    else {
        return true;
    };
    let resolved;
    let form_resources = match own_resources.map(|own| doc.resolve_object(own)) {
        Some(Ok(own)) => {
            resolved = own;
            &resolved
        }
        Some(Err(_)) => return true,
        None => resources,
    };
    if let Some(key) = &memo_key {
        // A form that reaches itself adds nothing new on the way back round.
        scan.verdicts.insert(key.clone(), false);
    }
    // The renderer resolves the font name in force through the form's own /Resources when it
    // defines that name, so the parent's verdict only carries over when it does not.
    let entry_font = match &inherited.name {
        Some(name) if own_resources.is_some() && font_is_defined(doc, form_resources, name) => FontInForce {
            name: inherited.name.clone(),
            type3: !font_is_not_type3(doc, form_resources, name),
        },
        _ => inherited.clone(),
    };
    let verdict = scan_type3_text(doc, &operators, form_resources, &entry_font, depth + 1, scan);
    if let Some(key) = memo_key {
        scan.verdicts.insert(key, verdict);
    }
    verdict
}

fn path_pixels(pixmap: &Pixmap, path: &tiny_skia::Path, transform: Transform, padding: f64) -> usize {
    let Some([left, top, right, bottom]) = crate::rendering::device_bounds(path, transform) else {
        return 0;
    };
    let span = |lo: f64, hi: f64, size: u32| {
        let limit = f64::from(size);
        ((hi + padding).ceil().clamp(0.0, limit) - (lo - padding).floor().clamp(0.0, limit)) as usize
    };
    span(left, right, pixmap.width()) * span(top, bottom, pixmap.height())
}

impl PageRenderer {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn record_pattern_flood_shape(
        &mut self,
        pattern: Option<&PatternShape>,
        path: &tiny_skia::Path,
        transform: Transform,
        rule: tiny_skia::FillRule,
        clip: Option<&tiny_skia::Mask>,
        gs: &GraphicsState,
    ) {
        let Some(pattern) = pattern else { return };
        if let Some(mut coverage) = self.rasterise_fill_coverage(path, transform, rule, clip) {
            for value in &mut coverage {
                *value = (f32::from(*value) * pattern.average / 255.0).round() as u8;
            }
            self.record_knockout_shape(Some(&coverage), gs, true);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn collect_inline_image_shape(
        &mut self,
        image: &Object,
        transform: Transform,
        gs: &GraphicsState,
        doc: &PdfDocument,
        clip: Option<&tiny_skia::Mask>,
        is_mask: bool,
    ) -> Result<()> {
        let Some((width, height)) = self.coverage_dimensions() else {
            return Ok(());
        };
        let mut scratch =
            Pixmap::new(width, height).ok_or_else(|| Error::InvalidPdf("knockout image shape alloc failed".into()))?;
        let state = Self::coverage_only_gs(gs);
        let result = if is_mask {
            self.render_image_mask(
                &mut scratch,
                image,
                None,
                transform,
                doc,
                clip,
                &state,
                (Transform::identity(), &Object::Dictionary(HashMap::new())),
            )
        } else {
            self.render_image(&mut scratch, image, None, transform, doc, clip, None, None, &state)
        };
        if result.is_err() {
            return Ok(());
        }
        let coverage = Self::extract_alpha_as_coverage(&scratch);
        if is_mask {
            self.record_knockout_shape(Some(&coverage), gs, true);
        } else if let Some(shape) = self.knockout_shape.as_mut() {
            shape.include(&coverage);
        }
        Ok(())
    }

    pub(super) fn record_knockout_shape(&mut self, coverage: Option<&[u8]>, gs: &GraphicsState, fill_side: bool) {
        let (Some(shape), Some(coverage)) = (self.knockout_shape.as_mut(), coverage) else {
            return;
        };
        shape.include(coverage);
        let inks = if fill_side {
            &gs.fill_spot_inks
        } else {
            &gs.stroke_spot_inks
        };
        if let Some(sidecar) = &self.cmyk_sidecar {
            for (name, _) in inks {
                // §8.6.6.4: `/All` paints every spot lane. ~keep
                if name == "All" {
                    for index in 0..sidecar.spot_names().len() {
                        shape.include_spot(index, coverage);
                    }
                } else if let Some(index) = sidecar.spot_index(name) {
                    shape.include_spot(index, coverage);
                }
            }
        }
    }

    pub(super) fn charge_path_work(
        &mut self,
        pixmap: &Pixmap,
        path: &tiny_skia::Path,
        transform: Transform,
        gs: &GraphicsState,
        op: &Operator,
    ) -> Result<()> {
        if !self.knockout_resources.active() {
            return Ok(());
        }
        let full_surface = self.coverage_dimensions().is_some()
            || gs.smask.is_some()
            || gs.fill_overprint
            || gs.stroke_overprint
            || gs.fill_pattern_name.is_some()
            || crate::rendering::pdf_blend_mode_is_nonseparable(&gs.blend_mode).is_some();
        let pixels = if full_surface {
            pixmap.data().len() / 4
        } else {
            let stroke = !matches!(op, Operator::Fill | Operator::FillEvenOdd);
            let extent = if stroke {
                let scale = (transform.sx.abs() + transform.kx.abs()).max(transform.ky.abs() + transform.sy.abs());
                f64::from(gs.line_width.abs()) * f64::from(gs.miter_limit.max(1.0)) * f64::from(scale)
            } else {
                0.0
            };
            path_pixels(pixmap, path, transform, 1.0 + extent)
        };
        self.knockout_resources.raster(pixels)
    }

    pub(super) fn reserve_raster_workspace(
        &mut self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        coverage_bytes_per_pixel: usize,
        sidecar_snapshots: usize,
    ) -> Result<Option<super::knockout_resources::Reservation>> {
        if !self.knockout_resources.active() {
            return Ok(None);
        }
        let coverage = if self.coverage_dimensions().is_some() {
            coverage_bytes_per_pixel
        } else {
            0
        };
        let snapshots = if self.cmyk_sidecar.is_some() {
            sidecar_snapshots
        } else if gs.fill_overprint || gs.stroke_overprint {
            1
        } else {
            0
        };
        let blend = usize::from(crate::rendering::pdf_blend_mode_is_nonseparable(&gs.blend_mode).is_some());
        let bytes = pixmap
            .data()
            .len()
            .checked_mul(snapshots + blend)
            .and_then(|value| (pixmap.data().len() / 4).checked_mul(coverage)?.checked_add(value));
        if bytes == Some(0) {
            return Ok(None);
        }
        self.knockout_resources.reserve(bytes).map(Some)
    }

    pub(super) fn reserve_operator_workspace(
        &mut self,
        pixmap: &Pixmap,
        gs: &GraphicsState,
        op: &Operator,
    ) -> Result<Option<super::knockout_resources::Reservation>> {
        let coverage = match op {
            Operator::Fill | Operator::FillEvenOdd => FILL_COVERAGE_BYTES,
            Operator::FillStroke
            | Operator::FillStrokeEvenOdd
            | Operator::CloseFillStroke
            | Operator::CloseFillStrokeEvenOdd => FILL_STROKE_COVERAGE_BYTES,
            Operator::Stroke
            | Operator::CloseStroke
            | Operator::InlineImage { .. }
            | Operator::PaintShading { .. }
            | Operator::Tj { .. }
            | Operator::TJ { .. }
            | Operator::Quote { .. }
            | Operator::DoubleQuote { .. } => STROKE_COVERAGE_BYTES,
            _ => return Ok(None),
        };
        // An opaque Normal fill has neither a compose-first nor an overprint
        // snapshot. Only the process or RGB mirror snapshot can be live.
        let plain_fill = matches!(op, Operator::Fill | Operator::FillEvenOdd)
            && gs.blend_mode == "Normal"
            && gs.fill_alpha >= 1.0
            && gs.smask.is_none()
            && !gs.fill_overprint
            && !self.is_pattern_space(&gs.fill_color_space);
        let sidecar_snapshots = if plain_fill { 1 } else { SIDECAR_SNAPSHOT_COPIES };
        self.reserve_raster_workspace(pixmap, gs, coverage, sidecar_snapshots)
    }

    pub(super) fn coverage_dimensions(&self) -> Option<(u32, u32)> {
        self.knockout_shape
            .as_ref()
            .map(|shape| shape.dimensions)
            .or_else(|| self.cmyk_sidecar.as_ref().map(|sidecar| sidecar.dims()))
    }

    /// How many text-show operators certainly charge a page-sized coverage raster, on top of the
    /// paint itself, while the pass runs: those that paint a side, in a font that is not Type 3,
    /// outside any optional-content layer, which may be excluded. The render mode is tracked through
    /// `q` and `Q`; `initial_text_mode` is the mode the group starts in, `None` where it inherits one
    /// this scan cannot see. Whatever cannot be shown to paint is left out, so the count never
    /// exceeds what the pass charges.
    pub(super) fn painting_text_shows(
        &self,
        operators: &[Operator],
        doc: &PdfDocument,
        resources: &Object,
        initial_text_mode: Option<u8>,
    ) -> usize {
        if self.text_ink_suppressed {
            return 0;
        }
        #[derive(Clone, Copy)]
        struct TextState {
            mode: Option<u8>,
            font_paints: bool,
        }
        let mut state = TextState {
            mode: initial_text_mode,
            font_paints: false,
        };
        let mut saved: Vec<TextState> = Vec::new();
        // Whether each open marked-content section is an optional-content layer, which may be excluded.
        let mut layers: Vec<bool> = Vec::new();
        let mut shows = 0;
        for operator in operators {
            match operator {
                Operator::SaveState => saved.push(state),
                Operator::RestoreState => {
                    state = saved.pop().unwrap_or(TextState {
                        mode: None,
                        font_paints: false,
                    });
                }
                Operator::Tr { render } => state.mode = Some(*render),
                Operator::Tf { font, .. } => state.font_paints = font_is_not_type3(doc, resources, font),
                Operator::BeginMarkedContent { .. } => layers.push(false),
                Operator::BeginMarkedContentDict { tag, .. } => layers.push(tag == "OC"),
                Operator::EndMarkedContent => {
                    layers.pop();
                }
                operator if super::is_text_show_operator(operator) => {
                    shows += usize::from(
                        !layers.contains(&true)
                            && state.font_paints
                            && matches!(state.mode, Some(0 | 1 | 2 | 4 | 5 | 6)),
                    );
                }
                _ => {}
            }
        }
        shows
    }

    /// How many path paints build a path that the pass then charges a page-sized surface for: the
    /// paints for which the renderer's own path builder, fed the operators since the last paint or
    /// `n`, returns a path. A paint outside any optional-content section that is or may be hidden
    /// counts; a section is left out unless the renderer's own check finds its layer visible. A paint
    /// with no path, or inside a hidden section, charges nothing, so it is left out and the count
    /// never exceeds the pass.
    pub(super) fn certain_path_paints(&self, operators: &[Operator], doc: &PdfDocument, resources: &Object) -> usize {
        let none = HashSet::new();
        let excluded = self.excluded_layers_snapshot.as_deref().unwrap_or(&none);
        let mut path = PathBuilder::new();
        let mut layers: Vec<bool> = Vec::new();
        let mut paints = 0;
        for operator in operators {
            match operator {
                Operator::BeginMarkedContent { .. } => layers.push(false),
                Operator::BeginMarkedContentDict { tag, properties } => layers.push(
                    tag == "OC"
                        && crate::optional_content::resolve_and_check_ocg_excluded(
                            properties,
                            Some(resources),
                            Some(doc),
                            excluded,
                        ),
                ),
                Operator::EndMarkedContent => {
                    layers.pop();
                }
                Operator::EndPath => path = PathBuilder::new(),
                operator if is_path_paint(operator) => {
                    // `s`, `b` and `b*` close the path before they paint, as the renderer does. ~keep
                    if matches!(
                        operator,
                        Operator::CloseStroke | Operator::CloseFillStroke | Operator::CloseFillStrokeEvenOdd
                    ) {
                        path.close();
                    }
                    let built = std::mem::replace(&mut path, PathBuilder::new()).finish().is_some();
                    paints += usize::from(built && !layers.contains(&true));
                }
                operator => extend_path(&mut path, operator),
            }
        }
        paints
    }

    pub(super) fn execute_knockout_group(
        &mut self,
        pixmap: &mut Pixmap,
        base_transform: Transform,
        operators: &[Operator],
        doc: &PdfDocument,
        page_num: usize,
        resources: &Object,
        initial_text_mode: Option<u8>,
    ) -> Result<Option<super::knockout_resources::WorkFallback>> {
        let entry = self.form_entry.take();
        let pixels = pixmap.width() as usize * pixmap.height() as usize;
        let (sidecar_bytes, spot_count) = self.cmyk_sidecar.as_ref().map_or((0, 0), |sidecar| {
            (
                sidecar.cmyk().len() + sidecar.spot_state().len(),
                sidecar.spot_names().len(),
            )
        });
        let paints = operators.iter().filter(|operator| is_paint_operator(operator)).count();
        if paints == 0 {
            return Ok(None);
        }
        let path_paints = operators.iter().filter(|operator| is_path_paint(operator)).count();
        let surfaces_in_pass = paints - path_paints
            + self.certain_path_paints(operators, doc, resources)
            + self.painting_text_shows(operators, doc, resources, initial_text_mode);
        let workspace = self.knockout_resources.knockout(
            pixels,
            pixmap.data().len(),
            sidecar_bytes,
            spot_count,
            paints,
            surfaces_in_pass,
        )?;
        let Some(workspace) = workspace else {
            self.form_entry = entry;
            return self.execute_without_knockout(pixmap, base_transform, operators, doc, page_num, resources);
        };
        let parent_shape = self.knockout_shape.take();
        // A Type 3 glyph procedure starts from no clip, so a group that may show one can paint
        // outside its own clip and keeps the whole page.
        let clip = entry
            .as_ref()
            .and_then(|entry| entry.clip.as_deref())
            .filter(|_| !may_show_type3_text(doc, operators, resources, true));
        let mut group = KnockoutGroup::new(self, pixmap, clip);
        self.form_entry = entry.clone();
        let result = self.execute_operators_with_backdrop(
            pixmap,
            base_transform,
            operators,
            doc,
            page_num,
            resources,
            Some(&mut group),
        );
        self.knockout_shape = parent_shape;
        if self.knockout_resources.work_exhausted() {
            group.backdrop.restore(self, pixmap);
            drop(group);
            drop(workspace);
            self.form_entry = entry;
            return self.execute_without_knockout(pixmap, base_transform, operators, doc, page_num, resources);
        }
        if let Some(parent) = self.knockout_shape.as_mut() {
            parent.include_shape(&group.shape);
        }
        group.accumulator.restore(self, pixmap);
        result.map(|_| None)
    }

    fn execute_without_knockout(
        &mut self,
        pixmap: &mut Pixmap,
        transform: Transform,
        operators: &[Operator],
        doc: &PdfDocument,
        page_num: usize,
        resources: &Object,
    ) -> Result<Option<super::knockout_resources::WorkFallback>> {
        let before = self.knockout_resources.degradations();
        let fallback = self.knockout_resources.fallback()?;
        if self.knockout_resources.degradations() != before {
            tracing::warn!(
                page_num,
                "knockout surface work limit reached; using non-knockout compositing"
            );
        }
        self.execute_operators(pixmap, transform, operators, doc, page_num, resources)?;
        Ok(Some(fallback))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rendering::{RenderOptions, sidecar::CmykSidecar};

    #[test]
    fn a_font_that_does_not_load_classifies_nothing() {
        let unreadable = crate::error::Error::ParseError {
            offset: 0,
            reason: "unreadable font".to_string(),
        };
        assert_eq!(font_selection_is_type3(Err(unreadable)), None);
    }

    fn document_with_failing_child(knockout: bool) -> PdfDocument {
        let invalid = "not-deflated";
        let content = "1 g 0 0 32 16 re f /Broken Do";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 16] /Contents 4 0 R >>".to_string(),
            "<< /Length 0 >>\nstream\n\nendstream".to_string(),
            format!(
                "<< /Type /XObject /Subtype /Form /Filter /FlateDecode /Length {} >>\nstream\n{invalid}\nendstream",
                invalid.len()
            ),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 32 16] \
                /Group << /S /Transparency /I true /K {knockout} >> \
                /Resources << /XObject << /Broken 5 0 R >> >> /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
        ];
        document_from_objects(&objects)
    }

    fn document_from_objects(objects: &[String]) -> PdfDocument {
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", offsets.len() + 1).as_bytes());
        for offset in &offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                offsets.len() + 1
            )
            .as_bytes(),
        );
        PdfDocument::from_bytes(bytes).expect("synthetic PDF")
    }

    /// A chain of `levels` forms, objects 4.., each painting the next `fan_out` times; the last
    /// paints `leaf`. Object 3 is the page's resource holder naming the first form.
    fn form_chain(levels: usize, fan_out: usize, leaf: &str, font_subtype: &str) -> PdfDocument {
        let mut objects = vec![
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [] /Count 0 >>".to_string(),
            "<< /Marker true >>".to_string(),
        ];
        for level in 0..levels {
            let last = level + 1 == levels;
            let content = if last {
                leaf.to_string()
            } else {
                "/C Do ".repeat(fan_out)
            };
            let child = if last {
                String::new()
            } else {
                format!("/C {} 0 R", 5 + level)
            };
            objects.push(format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << \
                /XObject << {child} >> /Font << /F1 << /Type /Font /Subtype /{font_subtype} >> >> >> \
                /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ));
        }
        document_from_objects(&objects)
    }

    fn scan_chain(doc: &PdfDocument, budget: usize, inherited: bool) -> (bool, usize) {
        scan_chain_with_font(doc, budget, inherited, None)
    }

    fn scan_chain_with_font(
        doc: &PdfDocument,
        budget: usize,
        inherited: bool,
        font_name: Option<&str>,
    ) -> (bool, usize) {
        let resources = Object::Dictionary(
            [(
                "XObject".to_string(),
                Object::Dictionary(
                    [("C".to_string(), Object::Reference(ObjectRef::new(4, 0)))]
                        .into_iter()
                        .collect(),
                ),
            )]
            .into_iter()
            .collect(),
        );
        let operators = crate::content::parser::parse_content_stream(b"/C Do").expect("page content");
        let mut scan = Type3Scan::new(budget);
        let font = FontInForce {
            name: font_name.map(str::to_string),
            type3: inherited,
        };
        let verdict = scan_type3_text(doc, &operators, &resources, &font, 0, &mut scan);
        (verdict, scan.decodes)
    }

    #[test]
    fn type3_scan_decodes_a_branching_form_tree_once_per_form() {
        let doc = form_chain(8, 10, "q Q", "Type1");
        let (verdict, decodes) = scan_chain(&doc, TYPE3_SCAN_FORM_BUDGET, false);
        assert!(!verdict, "no form shows text");
        assert_eq!(decodes, 8, "each form decodes once however many Do paint it");
    }

    #[test]
    fn type3_scan_over_budget_assumes_type3_text() {
        let doc = form_chain(8, 10, "q Q", "Type1");
        let (verdict, decodes) = scan_chain(&doc, 3, false);
        assert!(verdict);
        assert_eq!(decodes, 3);
    }

    #[test]
    fn type3_scan_resolves_the_inherited_font_name_in_the_child_resources() {
        let show = "BT (a) Tj ET";
        let redefined = form_chain(2, 1, show, "Type3");
        assert!(scan_chain_with_font(&redefined, TYPE3_SCAN_FORM_BUDGET, false, Some("F1")).0);
        let kept = form_chain(2, 1, show, "Type1");
        assert!(!scan_chain_with_font(&kept, TYPE3_SCAN_FORM_BUDGET, false, Some("F1")).0);
        assert!(scan_chain_with_font(&kept, TYPE3_SCAN_FORM_BUDGET, true, Some("F9")).0);
        assert!(!scan_chain_with_font(&kept, TYPE3_SCAN_FORM_BUDGET, false, Some("F9")).0);
    }

    #[test]
    fn type3_scan_finds_type3_text_in_a_nested_form_only() {
        let show = "BT /F1 12 Tf (a) Tj ET";
        let type3 = form_chain(3, 2, show, "Type3");
        assert!(scan_chain(&type3, TYPE3_SCAN_FORM_BUDGET, false).0);
        let type1 = form_chain(3, 2, show, "Type1");
        assert!(!scan_chain(&type1, TYPE3_SCAN_FORM_BUDGET, false).0);
    }

    #[test]
    fn knockout_group_with_a_clip_of_another_size_keeps_the_whole_page() {
        let renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        let pixmap = Pixmap::new(8, 6).expect("canvas");
        let mut clip = tiny_skia::Mask::new(4, 3).expect("clip");
        clip.data_mut()[5] = 255;
        let group = KnockoutGroup::new(&renderer, &pixmap, Some(&clip));
        assert_eq!(group.backdrop.rgba.byte_len(), 8 * 6 * 4);
        assert_eq!(group.accumulator.rgba.byte_len(), 8 * 6 * 4);
    }

    /// Scans `content` against `resources` of `doc`, where the font in force at the start is Type 3
    /// when `inherited` is true.
    fn scan_content(doc: &PdfDocument, content: &str, resources: &str, inherited: bool) -> bool {
        let resources = crate::parser::parse_object(resources.as_bytes())
            .expect("resources parse")
            .1;
        let operators = crate::content::parser::parse_content_stream(content.as_bytes()).expect("content");
        may_show_type3_text(doc, &operators, &resources, inherited)
    }

    /// A document whose object 4 is `form`, written under the header `header`.
    fn document_with_object(header: u32, form: &str) -> PdfDocument {
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (number, body) in [
            (1, "<< /Type /Catalog /Pages 2 0 R >>"),
            (2, "<< /Type /Pages /Kids [] /Count 0 >>"),
            (3, "<< >>"),
            (header, form),
        ] {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(b"xref\n0 5\n0000000000 65535 f \n");
        for offset in &offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        PdfDocument::from_bytes(bytes).expect("synthetic PDF")
    }

    fn scanned_form(entries: &str, content: &str) -> String {
        format!(
            "<< /Type /XObject /Subtype /Form /BBox [0 0 1 1] {entries} /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        )
    }

    const SHOW: &str = "BT (a) Tj ET";
    const FORM_RESOURCES: &str = "<< /XObject << /C 4 0 R >> >>";

    #[test]
    fn type3_scan_counts_the_inherited_and_the_restored_font() {
        let doc = document_with_object(4, "<< >>");
        let type1 = "<< /Font << /F1 << /Type /Font /Subtype /Type1 >> >> >>";
        assert!(scan_content(&doc, SHOW, type1, true), "inherited Type 3 font");
        assert!(!scan_content(&doc, SHOW, type1, false), "inherited other font");
        let restored = "q BT /F1 12 Tf (a) Tj ET Q BT (a) Tj ET";
        assert!(
            scan_content(&doc, restored, type1, true),
            "`Q` restores the Type 3 font"
        );
        assert!(!scan_content(&doc, restored, type1, false));
        assert!(
            scan_content(&doc, "Q BT (a) Tj ET", type1, false),
            "a `Q` with no `q` leaves an unknown font"
        );
    }

    #[test]
    fn type3_scan_past_the_nesting_limit_assumes_type3_text() {
        let limit = TYPE3_SCAN_DEPTH as usize;
        let within = form_chain(limit, 1, "q Q", "Type1");
        assert!(!scan_chain(&within, TYPE3_SCAN_FORM_BUDGET, false).0);
        // The leaf shows no text, so only the depth limit can make the longer chain count.
        let past = form_chain(limit + 1, 1, "q Q", "Type1");
        assert!(scan_chain(&past, TYPE3_SCAN_FORM_BUDGET, false).0);
    }

    #[test]
    fn type3_scan_of_a_readable_form_finds_its_inherited_type3_text() {
        let doc = document_with_object(4, &scanned_form("/Resources << >>", SHOW));
        assert!(scan_content(&doc, "/C Do", FORM_RESOURCES, true));
        assert!(!scan_content(&doc, "/C Do", FORM_RESOURCES, false));
    }

    #[test]
    fn type3_scan_assumes_type3_text_in_a_form_that_does_not_resolve() {
        let doc = document_with_object(9, &scanned_form("", SHOW));
        assert!(doc.load_object(ObjectRef::new(4, 0)).is_err(), "object 4 must not load");
        assert!(scan_content(&doc, "/C Do", FORM_RESOURCES, false));
    }

    #[test]
    fn type3_scan_assumes_type3_text_in_a_form_that_cannot_be_decoded() {
        let doc = document_with_object(4, &scanned_form("/Filter /FlateDecode", "not-deflated"));
        let form = doc.load_object(ObjectRef::new(4, 0)).expect("form loads");
        assert!(form.decode_stream_data().is_err(), "the form must not decode");
        assert!(scan_content(&doc, "/C Do", FORM_RESOURCES, false));
    }

    #[test]
    fn type3_scan_assumes_type3_text_where_the_form_resources_do_not_resolve() {
        // Object 9 is referenced as the form's resources but its header names another object.
        let mut bytes = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for (number, body) in [
            (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
            (2, "<< /Type /Pages /Kids [] /Count 0 >>".to_string()),
            (3, "<< >>".to_string()),
            (4, scanned_form("/Resources 5 0 R", SHOW)),
            (8, "<< >>".to_string()),
        ] {
            offsets.push(bytes.len());
            bytes.extend_from_slice(format!("{number} 0 obj\n{body}\nendobj\n").as_bytes());
        }
        let xref = bytes.len();
        bytes.extend_from_slice(b"xref\n0 6\n0000000000 65535 f \n");
        for offset in &offsets {
            bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        bytes.extend_from_slice(format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
        let doc = PdfDocument::from_bytes(bytes).expect("synthetic PDF");
        assert!(doc.load_object(ObjectRef::new(5, 0)).is_err(), "object 5 must not load");
        assert!(scan_content(&doc, "/C Do", FORM_RESOURCES, false));
    }

    #[test]
    fn failed_isolated_group_restores_parent_lanes_and_discards_its_shape() {
        for knockout in [false, true] {
            let doc = document_with_failing_child(knockout);
            let broken = doc.load_object(ObjectRef::new(5, 0)).expect("child stream");
            assert!(
                broken.decode_stream_data().is_err(),
                "child must exercise the decode error"
            );
            let form = doc.load_object(ObjectRef::new(6, 0)).expect("outer form");
            let dict = form.as_dict().expect("form dictionary");
            let data = form.decode_stream_data().expect("outer content");
            let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
            let mut pixmap = Pixmap::new(32, 16).expect("parent canvas");
            pixmap.fill(tiny_skia::Color::from_rgba8(51, 51, 51, 255));
            let parent_rgb = pixmap.data().to_vec();
            let mut sidecar = CmykSidecar::new(32, 16, vec!["TestInk".to_string()]);
            let (tint, alpha) = sidecar.spot_lane_mut(0).expect("spot lane");
            tint.fill(204);
            alpha.fill(255);
            renderer.cmyk_sidecar = Some(sidecar);
            renderer.knockout_shape = Some(KnockoutShape::new(32, 16));
            let result = renderer.render_form_xobject(
                &mut pixmap,
                dict,
                &data,
                Transform::identity(),
                &doc,
                0,
                dict.get("Resources").expect("form resources"),
            );
            assert!(result.is_err(), "outer group must report its child's failure");
            assert_eq!(pixmap.data(), parent_rgb);
            assert_eq!(
                renderer.cmyk_sidecar_spot_plane(0).expect("preserved lane"),
                vec![204; 32 * 16]
            );
            assert_eq!(
                renderer.knockout_shape.as_ref().expect("parent shape").coverage,
                vec![0; 32 * 16]
            );
        }
    }

    #[test]
    fn text_without_ink_render_keeps_parent_knockout_content() {
        let content = "0.2 g 0 0 32 16 re f BT /F1 12 Tf 8 2 Td 1 g (M) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 16] /Contents 4 0 R \
              /Group << /S /Transparency /K true >> \
              /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> >> >>"
                .to_string(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ];
        let doc = document_from_objects(&objects);
        let expected: Vec<u8> = (0..32 * 16).flat_map(|_| [51, 51, 51, 255]).collect();
        let visible = PageRenderer::new(RenderOptions::with_dpi(72).as_raw())
            .render_page(&doc, 0)
            .expect("visible page");
        assert_ne!(visible.data, expected, "visible control must paint real glyphs");
        let hidden = PageRenderer::new(RenderOptions::with_dpi(72).as_raw())
            .without_text_ink()
            .render_page(&doc, 0)
            .expect("page without glyph ink");
        assert_eq!(hidden.data, expected);
    }
    fn knockout_document(paints: usize, size: u32, page_group: bool) -> PdfDocument {
        let content = "0.2 g 0 0 256 256 re f ".repeat(paints);
        knockout_document_with_content(&content, size, page_group)
    }

    fn knockout_document_with_content(content: &str, size: u32, page_group: bool) -> PdfDocument {
        let group = "/Group << /S /Transparency /K true >>";
        let page_content = if page_group { content } else { "/Fm Do" };
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {size} {size}] /Contents 4 0 R {} /Resources << /XObject << /Fm 5 0 R >> >> >>",
                if page_group { group } else { "" }
            ),
            format!(
                "<< /Length {} >>\nstream\n{page_content}\nendstream",
                page_content.len()
            ),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 {size} {size}] /Group << /S /Transparency /I true /K false >> /Length {} >>\nstream\n{content}\nendstream",
                content.len()
            ),
        ];
        document_from_objects(&objects)
    }

    #[test]
    fn knockout_paints_are_executed_once_as_the_group_grows() {
        for paints in [8, 32, 128] {
            let doc = knockout_document(paints, 16, true);
            let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
            let image = renderer.render_page(&doc, 0).expect("render real knockout PDF");
            assert_eq!(&image.data[..4], &[51, 51, 51, 255]);
            assert_eq!(renderer.paint_operator_calls, paints, "each paint executes once");
        }
    }

    #[test]
    fn isolated_rgb_only_group_does_not_clone_parent_rgba() {
        let doc = knockout_document(1, 16, false);
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        let image = renderer.render_page(&doc, 0).expect("isolated RGB form");
        assert_eq!(&image.data[..4], &[51, 51, 51, 255]);
        assert!(renderer.cmyk_sidecar.is_none(), "RGB-only control has no sidecar");
        assert_eq!(
            renderer.rgba_snapshot_bytes.load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }

    #[test]
    fn knockout_scratch_refuses_a_budget_that_only_fits_live_pixels() {
        let doc = knockout_document(1, 512, true);
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        let result = renderer.render_page_with_budget(
            0,
            &doc,
            Some(super::super::PngRenderBudget {
                max_working_bytes: 512 * 512 * 12 + 256 * 1024,
                minimum_dpi: 72,
            }),
        );
        assert!(
            result.is_err(),
            "new knockout scratch must fit the admitted working budget"
        );
    }
    #[test]
    fn first_knockout_stroke_scratch_must_fit_the_admitted_budget() {
        let budget = || super::super::PngRenderBudget {
            max_working_bytes: 15 * 512 * 512,
            minimum_dpi: 72,
        };
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        let normal = knockout_document_with_content("0 G 8 w 0 256 m 512 256 l S", 512, false);
        assert!(renderer.render_page_with_budget(0, &normal, Some(budget())).is_ok());
        let knockout = knockout_document_with_content("0 G 8 w 0 256 m 512 256 l S", 512, true);
        let refused = renderer.render_page_with_budget(0, &knockout, Some(budget()));
        assert!(
            refused.is_err(),
            "first stroke allocates an RGBA scratch and alpha coverage"
        );
    }

    #[test]
    fn ordinary_rgb_group_budget_allows_many_small_fills() {
        let body = "0.2 g 0 0 1 1 re f ".repeat(1_040);
        let doc = knockout_document_with_content(&body, 1024, false);
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        let result = renderer
            .render_page_with_budget(
                0,
                &doc,
                Some(super::super::PngRenderBudget {
                    max_working_bytes: 15 * 1024 * 1024,
                    minimum_dpi: 72,
                }),
            )
            .expect("tiny fills do not rasterize the full surface");
        assert_eq!(renderer.paint_operator_calls, 1_041);
        let last_row = (1023 * 1024) * 4;
        assert_eq!(&result.0.data[last_row..last_row + 4], &[51, 51, 51, 255]);
    }

    fn text_work_document(paints: usize, form: bool) -> PdfDocument {
        let body = format!("0.2 g /Half gs BT /F1 8 Tf 0 8 Td {} ET", "(M) Tj ".repeat(paints));
        let resources = "/Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> /ExtGState << /Half << /ca 0.5 >> /Blend << /BM /Multiply >> >> /XObject << /Fm 5 0 R >>";
        let page = if form { "/Blend gs /Fm Do" } else { body.as_str() };
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 32 16] /Contents 4 0 R /Resources << {resources} >> {} >>",
                if form {
                    ""
                } else {
                    "/Group << /S /Transparency /K true >>"
                }
            ),
            format!("<< /Length {} >>\nstream\n{page}\nendstream", page.len()),
            format!(
                "<< /Type /XObject /Subtype /Form /BBox [0 0 32 16] /Group << /S /Transparency /I false /K true >> /Length {} >>\nstream\n{body}\nendstream",
                body.len()
            ),
        ];
        document_from_objects(&objects)
    }

    #[test]
    fn knockout_text_and_nonisolated_alpha_pass_have_linear_paint_counts() {
        for form in [false, true] {
            for paints in [8, 32, 128] {
                let doc = text_work_document(paints, form);
                let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
                let image = renderer.render_page(&doc, 0).expect("real glyph knockout render");
                assert!(
                    image.data.as_chunks::<4>().0.iter().any(|pixel| pixel[0] < 240),
                    "visible glyph control must contain ink"
                );
                let expected = if form { 2 * paints + 1 } else { paints };
                assert_eq!(renderer.paint_operator_calls, expected);
            }
        }
    }

    #[test]
    fn knockout_plan_that_cannot_finish_degrades_before_the_pass_and_paints_once() {
        // 13_700 fills of a 256x256 page plan 898M pixels and then charge 898M more while they run,
        // past the 1G limit. The pass used to run for about 2_700 paints (2^30 less 13_700 x 65_536, over 65_536) before the limit stopped it
        // and every paint ran again without knockout, so the paints executed were more than the page has.
        let paints = 13_700;
        let doc = knockout_document_with_content(&"0.2 g 0 0 1 1 re f ".repeat(paints), 256, true);
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        let image = renderer
            .render_page(&doc, 0)
            .expect("work-limited group remains renderable");
        let corner = 255 * 256 * 4;
        assert_eq!(&image.data[corner..corner + 4], &[51, 51, 51, 255]);
        assert_eq!(renderer.paint_operator_calls, paints, "each paint executes once");
        assert_eq!(
            renderer.rgba_snapshot_bytes.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "the degradation is decided before any knockout backdrop is captured"
        );
    }

    #[test]
    fn excessive_knockout_surface_work_degrades_without_snapshotting_each_paint() {
        let doc = knockout_document_with_content(&"0.2 g 0 0 1 1 re f ".repeat(20_000), 256, true);
        let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72).as_raw());
        renderer
            .render_page(&doc, 0)
            .expect("work-limited group remains renderable");
        assert_eq!(
            renderer.paint_operator_calls, 20_000,
            "normal fallback executes every paint once"
        );
        assert_eq!(
            renderer.rgba_snapshot_bytes.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "preflight degradation allocates no knockout backdrops"
        );
    }
}
