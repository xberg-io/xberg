//! Which text of a `/PlacedPDF` region the page shows. A glyph does not show when the clip leaves its
//! centre out, or when the box of a later paint holds its centre: a fill, a stroke, a picture or a shading,
//! of any colour, transparency and outline. The reader that judges only adds text to a read that left it
//! out, so doubt is enough to leave a glyph out. ~keep
//!
//! The text parser of a page without a placed region skips paths and clips, so this state is tracked
//! only where such a region exists. ~keep

use super::*;
use crate::geometry::Point;

mod discovery;

/// The chords that stand for one curve of a clip path.
const CHORDS: u8 = 8;
/// The most points of the clip paths in force that a glyph is tested against. Under more of them, no
/// glyph counts as shown.
const MAX_CLIP_POINTS: usize = 4096;

/// A clip path.
#[derive(Debug)]
struct ClipShape {
    /// The subpaths on the page. Each one closes from its last point to its first.
    paths: Vec<Vec<Point>>,
    even_odd: bool,
    /// The shape in force before this one.
    outer: Option<usize>,
    /// The points of this shape and of the ones before it.
    points: usize,
}

impl ClipShape {
    /// Whether the inside of the path holds `point`, by the fill rule of the clip operator.
    fn holds(&self, point: Point) -> bool {
        let mut winding = 0_i32;
        for path in &self.paths {
            for (from, to) in path.iter().zip(path.iter().cycle().skip(1)) {
                if (from.y <= point.y) != (to.y <= point.y)
                    && from.x + (point.y - from.y) / (to.y - from.y) * (to.x - from.x) > point.x
                {
                    winding += if to.y > from.y { 1 } else { -1 };
                }
            }
        }
        if self.even_odd { winding % 2 != 0 } else { winding != 0 }
    }

    /// Whether all clips in force at a draw hold this point.
    fn chain_holds(shapes: &[Self], last: Option<usize>, point: Point) -> bool {
        let Some(last) = last else {
            return true;
        };
        shapes[last].points <= MAX_CLIP_POINTS
            && std::iter::successors(Some(last), |&index| shapes[index].outer).all(|index| shapes[index].holds(point))
    }
}

/// What a paint covers inside its box.
#[derive(Debug)]
enum Outline {
    /// A stroked line: the points within `reach` of it.
    Line { from: Point, to: Point, reach: f32 },
    /// A fill: the inside of its path.
    Fill(ClipShape),
}

impl Outline {
    fn holds(&self, point: Point) -> bool {
        match self {
            Outline::Line { from, to, reach } => {
                let (dx, dy) = (to.x - from.x, to.y - from.y);
                let length = dx * dx + dy * dy;
                let along = if length > 0.0 {
                    (((point.x - from.x) * dx + (point.y - from.y) * dy) / length).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let (x, y) = (from.x + along * dx - point.x, from.y + along * dy - point.y);
                x * x + y * y <= reach * reach
            }
            Outline::Fill(shape) => shape.holds(point),
        }
    }
}

/// A box on the page: a clip, a cover or a glyph.
#[derive(Debug, Clone, Copy)]
pub(super) struct ClipBox {
    min_x: f32,
    min_y: f32,
    max_x: f32,
    max_y: f32,
}

impl ClipBox {
    fn at(point: Point) -> Self {
        Self {
            min_x: point.x,
            min_y: point.y,
            max_x: point.x,
            max_y: point.y,
        }
    }

    /// The box around both.
    fn with(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.min(other.min_x),
            min_y: self.min_y.min(other.min_y),
            max_x: self.max_x.max(other.max_x),
            max_y: self.max_y.max(other.max_y),
        }
    }

    /// The part of both. Two boxes that share nothing give a box that holds nothing.
    fn within(self, other: Self) -> Self {
        Self {
            min_x: self.min_x.max(other.min_x),
            min_y: self.min_y.max(other.min_y),
            max_x: self.max_x.min(other.max_x),
            max_y: self.max_y.min(other.max_y),
        }
    }

    fn has_area(self) -> bool {
        self.max_x > self.min_x && self.max_y > self.min_y
    }

    /// The box grown by `by` on each side.
    fn grown(self, by: f32) -> Self {
        Self {
            min_x: self.min_x - by,
            min_y: self.min_y - by,
            max_x: self.max_x + by,
            max_y: self.max_y + by,
        }
    }

    fn holds_exactly(&self, x: f32, y: f32) -> bool {
        self.min_x <= x && x <= self.max_x && self.min_y <= y && y <= self.max_y
    }
}

/// The cell sizes of [`Covers`], in points. An extent past the largest is not cut into cells.
const CELL_SIZES: [f32; 3] = [8.0, 64.0, 512.0];

/// A cell: the size of each axis, as a place in [`CELL_SIZES`], and the column and row of the cell.
type Cell = (u8, u8, i32, i32);

/// A paint and the clip in force when it was drawn.
#[derive(Clone, Copy, Debug)]
struct Cover {
    order: usize,
    bounds: ClipBox,
    outline: Option<u32>,
    clip: Option<usize>,
}

/// The boxes of the paints that cover, by the cells of the page that they reach. Each axis of a cover takes the
/// smallest cell size that holds its extent, so a cover stands in two cells of an axis at most, and a glyph
/// reads one cell for each pair of sizes in use. Each cover has the number of glyph runs before it, and a
/// cell holds its covers in paint order. ~keep
#[derive(Debug, Default)]
struct Covers {
    cells: HashMap<Cell, Vec<Cover>>,
    /// The outlines of the covers that have one.
    outlines: Vec<Outline>,
    /// The pairs of sizes that hold a cover.
    sizes: HashSet<(u8, u8)>,
}

impl Covers {
    fn size_of(extent: f32) -> u8 {
        CELL_SIZES
            .iter()
            .position(|&size| extent <= size)
            .unwrap_or(CELL_SIZES.len()) as u8
    }

    /// The column or row that holds `at`. An axis that is not cut has the one cell.
    fn index(size: u8, at: f32) -> i32 {
        CELL_SIZES
            .get(usize::from(size))
            .map_or(0, |&points| (at / points).floor() as i32)
    }

    fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    /// Add a cover that paints its box, or only the part of it that `outline` holds. The caller adds the
    /// covers in paint order.
    fn push(&mut self, order: usize, cover: ClipBox, outline: Option<Outline>, clip: Option<usize>) {
        // A box without an area paints nothing. ~keep
        if !cover.has_area() {
            return;
        }
        let outline = outline.map(|outline| {
            self.outlines.push(outline);
            (self.outlines.len() - 1) as u32
        });
        let wide = Self::size_of(cover.max_x - cover.min_x);
        let high = Self::size_of(cover.max_y - cover.min_y);
        self.sizes.insert((wide, high));
        for column in Self::index(wide, cover.min_x)..=Self::index(wide, cover.max_x) {
            for row in Self::index(high, cover.min_y)..=Self::index(high, cover.max_y) {
                self.cells.entry((wide, high, column, row)).or_default().push(Cover {
                    order,
                    bounds: cover,
                    outline,
                    clip,
                });
            }
        }
    }

    /// Whether a cover painted after the run `order` holds the centre of `glyph`. Covers that together
    /// hide a glyph hold its centre with one of them.
    fn hide(&self, glyph: ClipBox, order: usize, shapes: &[ClipShape]) -> bool {
        let x = (glyph.min_x + glyph.max_x) / 2.0;
        let y = (glyph.min_y + glyph.max_y) / 2.0;
        self.sizes.iter().any(|&(wide, high)| {
            let cell = (wide, high, Self::index(wide, x), Self::index(high, y));
            self.cells.get(&cell).is_some_and(|covers| {
                let later = covers.partition_point(|cover| cover.order <= order);
                covers[later..].iter().any(|cover| {
                    let point = Point { x, y };
                    cover.bounds.holds_exactly(x, y)
                        && ClipShape::chain_holds(shapes, cover.clip, point)
                        && cover
                            .outline
                            .is_none_or(|index| self.outlines[index as usize].holds(point))
                })
            })
        })
    }
}

/// The centre on the page of the box that a run of glyphs fills. The box starts at `origin`, runs `advance`
/// along the image of the text x axis and `size` along the image of the text y axis under `rendering`,
/// which is `Tm × CTM` (ISO 32000-1 §9.4.4). Both lengths are signed and in page units, as a span's box
/// holds them, so a flip, a turn, a slant or a negative size needs no case of its own.
pub(super) fn glyph_box_centre(origin: Point, rendering: &Matrix, advance: f32, size: f32) -> Point {
    let advance_scale = rendering.advance_scale();
    let cross_scale = rendering.cross_scale();
    let u = if advance_scale > 0.0 {
        advance / advance_scale
    } else {
        0.0
    };
    let v = if cross_scale > 0.0 { size / cross_scale } else { 0.0 };
    Point {
        x: origin.x + 0.5 * (u * rendering.a + v * rendering.c),
        y: origin.y + 0.5 * (u * rendering.b + v * rendering.d),
    }
}

/// The part of the graphics state that the text reader does not keep and `q` saves.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct PaintState {
    pub(super) clip: Option<ClipBox>,
    /// The /BBox of the forms in hand. It cuts a cover as the clip does.
    frame: Option<ClipBox>,
    /// The last clip path in force, in [`PlacedPaint::shapes`].
    shape: Option<usize>,
    /// Inside a form of a layer that is off: it shows nothing and covers nothing.
    pub(super) off: bool,
}

/// The scope of a form, including the working state above the graphics-stack limit.
pub(super) enum PaintFrame {
    Untracked(PaintState),
    Tracked {
        depth: usize,
        floor: usize,
        overflow_state: Option<PaintState>,
    },
}

/// Byte indexes in one ASCII Tj string in the decoded Form operator stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct FormGlyphSource {
    pub(super) form: ObjectRef,
    pub(super) operator: usize,
    pub(super) start: usize,
    pub(super) len: usize,
}

impl FormGlyphSource {
    fn slice(self, range: std::ops::Range<usize>) -> Option<Self> {
        (range.end <= self.len).then_some(Self {
            form: self.form,
            operator: self.operator,
            start: self.start + range.start,
            len: range.len(),
        })
    }
}

struct VisibleFragment {
    span: TextSpan,
    source: Option<FormGlyphSource>,
}

impl VisibleFragment {
    fn into_span(self) -> TextSpan {
        debug_assert!(self.source.is_none_or(|source| source.len == self.span.text.len()));
        self.span
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct SpanPaint {
    rendering: Matrix,
    shape: Option<usize>,
    pub(super) draw_order: usize,
    pub(super) source: Option<FormGlyphSource>,
}

#[derive(Debug)]
struct PendingCover {
    order: usize,
    bounds: ClipBox,
    outline: Option<Outline>,
    clip: Option<usize>,
}

/// A repeated paint-only Form's pending covers and the caller path it temporarily replaces.
#[derive(Debug)]
struct CoverReplay {
    covers: Vec<PendingCover>,
    shape_start: usize,
    path: Option<ClipBox>,
    segments: Vec<(ClipBox, Option<(Point, Point)>)>,
    pen: Option<(Point, Point)>,
    pending_clip: Option<bool>,
    outline: Vec<Vec<Point>>,
    outline_points: usize,
}

#[derive(Debug, Default)]
pub(super) struct PlacedPaint {
    /// The content in hand holds a placed region: paths and clips are read.
    pub(super) track: bool,
    /// The box around the path in hand.
    path: Option<ClipBox>,
    /// The box of each part of the path in hand, for a stroke, which paints the outline only.
    segments: Vec<(ClipBox, Option<(Point, Point)>)>,
    /// The first and the current point of the subpath in hand, on the page.
    pen: Option<(Point, Point)>,
    /// A clip waits for the path to end; `true` under the even-odd rule.
    pending_clip: Option<bool>,
    shapes: Vec<ClipShape>,
    /// The subpaths of the path in hand, curves as chords, and the number of their points.
    outline: Vec<Vec<Point>>,
    outline_points: usize,
    pub(super) state: PaintState,
    saved: Vec<PaintState>,
    /// Like the graphics state stack, scopes beyond the limit share one working state.
    overflow: usize,
    overflow_base: Option<PaintState>,
    /// The depth that a `Q` of the form in hand does not go below.
    floor: usize,
    covers: Covers,
    cover_replay: Option<CoverReplay>,
    /// The `Tm × CTM` of each placed span that can show, by sequence number, and the last clip path
    /// in force for it.
    spans: HashMap<usize, SpanPaint>,
    /// In a judged read, the sequence numbers of the placed spans that the rule rejects.
    pub(super) placed: Option<HashSet<usize>>,
}

impl PlacedPaint {
    pub(super) fn new(track: bool) -> Self {
        Self {
            track,
            ..Self::default()
        }
    }

    /// Enter a form that paints under `ctm`.
    pub(super) fn enter_form(&mut self, bbox: Option<[f32; 4]>, ctm: &Matrix) {
        let Some([x0, y0, x1, y1]) = bbox else {
            return;
        };
        let corner = |x: f32, y: f32| ClipBox::at(ctm.transform_point(x, y));
        let frame = corner(x0, y0)
            .with(corner(x1, y0))
            .with(corner(x0, y1))
            .with(corner(x1, y1));
        self.state.frame = Some(self.state.frame.map_or(frame, |outer| outer.within(frame)));
    }

    /// `q`.
    pub(super) fn save(&mut self) {
        if !self.track {
            return;
        }
        if self.saved.len() >= crate::content::graphics_state::MAX_GRAPHICS_STATE_DEPTH - 1 {
            self.overflow_base.get_or_insert(self.state);
            self.overflow = self.overflow.saturating_add(1);
            return;
        }
        self.saved.push(self.state);
    }

    /// `Q`.
    pub(super) fn restore(&mut self) {
        if !self.track || self.saved.len() + self.overflow <= self.floor {
            return;
        }
        if self.overflow > 0 {
            self.overflow -= 1;
            if self.overflow == 0
                && let Some(state) = self.overflow_base.take()
            {
                self.state = state;
            }
        } else if let Some(state) = self.saved.pop() {
            self.state = state;
        }
    }

    /// Enter a form: its `q` and `Q` must not change the state of its caller.
    pub(super) fn enter_isolated(&mut self) -> PaintFrame {
        if !self.track {
            // A nested form can start tracking. Its caller's bounds and layer still apply,
            // and must be restored on return without growing the graphics-state stack. ~keep
            return PaintFrame::Untracked(self.state);
        }
        let frame = PaintFrame::Tracked {
            depth: self.saved.len() + self.overflow,
            floor: self.floor,
            overflow_state: (self.overflow > 0).then_some(self.state),
        };
        self.save();
        self.floor = self.saved.len() + self.overflow;
        frame
    }

    /// Return to the state at [`Self::enter_isolated`], whatever `q` and `Q` ran since.
    pub(super) fn leave_isolated(&mut self, frame: PaintFrame) {
        let (depth, floor, overflow_state) = match frame {
            PaintFrame::Untracked(state) => {
                self.state = state;
                return;
            }
            PaintFrame::Tracked {
                depth,
                floor,
                overflow_state,
            } => (depth, floor, overflow_state),
        };
        self.floor = 0;
        while self.saved.len() + self.overflow > depth {
            self.restore();
        }
        if let Some(state) = overflow_state {
            self.state = state;
        }
        self.floor = floor;
    }

    pub(super) fn begin_cover_replay(&mut self) {
        debug_assert!(self.cover_replay.is_none());
        self.cover_replay = Some(CoverReplay {
            covers: Vec::new(),
            shape_start: self.shapes.len(),
            path: self.path.take(),
            segments: std::mem::take(&mut self.segments),
            pen: self.pen.take(),
            pending_clip: self.pending_clip.take(),
            outline: std::mem::take(&mut self.outline),
            outline_points: std::mem::take(&mut self.outline_points),
        });
    }

    pub(super) fn finish_cover_replay(&mut self, completed: bool) {
        let replay = self.cover_replay.take().expect("cover replay opened");
        self.path = replay.path;
        self.segments = replay.segments;
        self.pen = replay.pen;
        self.pending_clip = replay.pending_clip;
        self.outline = replay.outline;
        self.outline_points = replay.outline_points;
        if completed {
            for cover in replay.covers {
                self.covers.push(cover.order, cover.bounds, cover.outline, cover.clip);
            }
        } else {
            // The enclosing Form frame restores the caller's clip pointer.
            self.shapes.truncate(replay.shape_start);
        }
    }

    /// Note a paint over `cover`, as far as the clip and the form let it through.
    fn cover(&mut self, order: usize, cover: ClipBox) {
        self.cover_outlined(order, cover, None);
    }

    /// Note a paint over the part of `cover` that `outline` holds.
    fn cover_outlined(&mut self, order: usize, mut cover: ClipBox, outline: Option<Outline>) {
        if self.state.off {
            return;
        }
        for clip in self.state.clip.iter().chain(&self.state.frame) {
            cover = cover.within(*clip);
        }
        let clip = self.state.shape;
        if let Some(replay) = &mut self.cover_replay {
            if cover.has_area() {
                replay.covers.push(PendingCover {
                    order,
                    bounds: cover,
                    outline,
                    clip,
                });
            }
        } else {
            self.covers.push(order, cover, outline, clip);
        }
    }

    /// The path in hand as the outline of a fill, if it is within the bound on points.
    fn fill_outline(&self, even_odd: bool) -> Option<Outline> {
        (self.outline_points <= MAX_CLIP_POINTS && !self.outline.is_empty()).then(|| {
            Outline::Fill(ClipShape {
                paths: self.outline.clone(),
                even_odd,
                outer: None,
                points: self.outline_points,
            })
        })
    }

    /// Keep the box of each part of the path, as the construction operator `op` draws it.
    fn follow(&mut self, op: &Operator, ctm: &Matrix) {
        let at = |x: f32, y: f32| ctm.transform_point(x, y);
        let (controls, end) = match *op {
            Operator::MoveTo { x, y } => {
                self.pen = Some((at(x, y), at(x, y)));
                return;
            }
            Operator::LineTo { x, y } => (None, at(x, y)),
            Operator::CurveTo { x1, y1, x2, y2, x3, y3 } => (Some((Some(at(x1, y1)), at(x2, y2))), at(x3, y3)),
            Operator::CurveToV { x2, y2, x3, y3 } => (Some((None, at(x2, y2))), at(x3, y3)),
            Operator::CurveToY { x1, y1, x3, y3 } => (Some((Some(at(x1, y1)), at(x3, y3))), at(x3, y3)),
            Operator::Rectangle { x, y, width, height } => {
                let round = [at(x, y), at(x + width, y), at(x + width, y + height), at(x, y + height)];
                for side in 0..4 {
                    let (from, to) = (round[side], round[(side + 1) % 4]);
                    self.segments
                        .push((ClipBox::at(from).with(ClipBox::at(to)), Some((from, to))));
                }
                self.add_to_outline(None, &round);
                self.pen = Some((round[0], round[0]));
                return;
            }
            _ => return,
        };
        let Some((first, current)) = self.pen else {
            return;
        };
        // A line or a curve from the point that closed a subpath starts a new one. ~keep
        let from = Some(current);
        match controls {
            None => {
                self.segments
                    .push((ClipBox::at(current).with(ClipBox::at(end)), Some((current, end))));
                self.add_to_outline(from, &[end]);
            }
            Some((one, two)) => {
                let one = one.unwrap_or(current);
                let points = chords([current, one, two, end]);
                let mut start = current;
                for &point in &points {
                    self.segments
                        .push((ClipBox::at(start).with(ClipBox::at(point)), Some((start, point))));
                    start = point;
                }
                self.add_to_outline(from, &points);
            }
        }
        self.pen = Some((first, end));
    }

    /// Add `points` to the outline: to the subpath that ends at `from`, or else as a subpath of their own.
    fn add_to_outline(&mut self, from: Option<Point>, points: &[Point]) {
        self.outline_points = self.outline_points.saturating_add(points.len());
        if self.outline_points > MAX_CLIP_POINTS {
            return;
        }
        let last = self.outline.last().and_then(|path| path.last());
        if from.is_none() || last.is_none_or(|last| Some(*last) != from) {
            self.outline.push(from.into_iter().collect());
        }
        if let Some(path) = self.outline.last_mut() {
            path.extend_from_slice(points);
        }
    }

    /// Put the outline in force as a clip.
    fn clip_to_outline(&mut self, even_odd: bool) {
        let outer = self.state.shape;
        let before = outer.map_or(0, |index| self.shapes[index].points);
        self.shapes.push(ClipShape {
            paths: std::mem::take(&mut self.outline),
            even_odd,
            outer,
            points: before.saturating_add(self.outline_points.max(1)),
        });
        self.state.shape = Some(self.shapes.len() - 1);
    }

    /// Whether the clip path `last` and the ones around it all hold `point`.
    fn shapes_hold(&self, last: Option<usize>, point: Point) -> bool {
        ClipShape::chain_holds(&self.shapes, last, point)
    }

    pub(super) fn note_span(&mut self, sequence: usize, rendering: &Matrix, source: Option<FormGlyphSource>) {
        if !self.state.off {
            self.spans.insert(
                sequence,
                SpanPaint {
                    rendering: *rendering,
                    shape: self.state.shape,
                    draw_order: sequence,
                    source,
                },
            );
        }
    }

    /// Reusing a first-draw glyph requires the same unclipped caller state.
    pub(super) fn plain_replay_entry(&self, additional_saves: usize) -> bool {
        self.state.clip.is_none()
            && self.state.frame.is_none()
            && self.state.shape.is_none()
            && !self.state.off
            && self.path.is_none()
            && self.pending_clip.is_none()
            && self.cover_replay.is_none()
            && self.overflow == 0
            && self
                .saved
                .len()
                .checked_add(additional_saves)
                .is_some_and(|depth| depth < crate::content::graphics_state::MAX_GRAPHICS_STATE_DEPTH)
    }

    /// Publish the later draw orders only after the entire replay succeeds.
    pub(super) fn advance_replayed_spans(&mut self, orders: &[(usize, usize)]) {
        for &(sequence, order) in orders {
            if let Some(paint) = self.spans.get_mut(&sequence) {
                paint.draw_order = order;
            }
        }
    }

    pub(super) fn span_paint(&self, sequence: usize) -> Option<SpanPaint> {
        self.spans.get(&sequence).copied()
    }

    /// The output sequence changes but the source operator and draw order stay fixed.
    pub(super) fn inherit_span_paint(&mut self, sequence: usize, mut paint: SpanPaint, range: std::ops::Range<usize>) {
        paint.source = paint.source.and_then(|source| source.slice(range));
        self.spans.insert(sequence, paint);
    }

    fn keep_visible_pieces(&self, span: TextSpan, paint: &SpanPaint) -> Vec<VisibleFragment> {
        let size = span.bbox.height;
        let origin = Point {
            x: span.bbox.x,
            y: span.bbox.y,
        };
        let advance = span.bbox.width;
        let rendering = &paint.rendering;
        shown_pieces(span, rendering, advance, paint.source, |from, to| {
            self.shapes_hold(paint.shape, glyph_box_centre(origin, rendering, from + to, size))
                && !self.covers.hide(
                    run_box(origin, rendering, from, to, size),
                    paint.draw_order,
                    &self.shapes,
                )
        })
    }
}

/// The points after the first of the chords that stand for a cubic Bézier curve.
fn chords([a, b, c, d]: [Point; 4]) -> Vec<Point> {
    (1..=CHORDS)
        .map(|step| {
            let t = f32::from(step) / f32::from(CHORDS);
            let s = 1.0 - t;
            let (one, two, three, four) = (s * s * s, 3.0 * s * s * t, 3.0 * s * t * t, t * t * t);
            Point {
                x: one * a.x + two * b.x + three * c.x + four * d.x,
                y: one * a.y + two * b.y + three * c.y + four * d.y,
            }
        })
        .collect()
}

/// A box that holds the whole page.
const EVERYWHERE: ClipBox = ClipBox {
    min_x: f32::MIN,
    min_y: f32::MIN,
    max_x: f32::MAX,
    max_y: f32::MAX,
};

/// The box on the page of the square that an image fills.
fn unit_square(ctm: &Matrix) -> ClipBox {
    let corner = |x: f32, y: f32| ClipBox::at(ctm.transform_point(x, y));
    corner(0.0, 0.0)
        .with(corner(1.0, 0.0))
        .with(corner(0.0, 1.0))
        .with(corner(1.0, 1.0))
}

/// The box on the page of the part `from..to` of a run's advance, down to the descenders.
fn run_box(origin: Point, rendering: &Matrix, from: f32, to: f32, size: f32) -> ClipBox {
    let along = rendering.advance_scale().max(f32::EPSILON);
    let across = rendering.cross_scale().max(f32::EPSILON);
    let corner = |u: f32, v: f32| {
        ClipBox::at(Point {
            x: origin.x + u / along * rendering.a + v / across * rendering.c,
            y: origin.y + u / along * rendering.b + v / across * rendering.d,
        })
    };
    let (low, high) = (-0.2 * size, 0.8 * size);
    corner(from, low)
        .with(corner(to, low))
        .with(corner(from, high))
        .with(corner(to, high))
}

impl<'doc> TextExtractor<'doc> {
    /// Read one operator for the clip of the page.
    pub(super) fn track_clip(&mut self, op: &Operator) -> Result<()> {
        // The text parse does not keep the line width, which widens a stroke that can cover text. ~keep
        if let Operator::SetLineWidth { width } = op {
            self.state_stack.current_mut().line_width = *width;
        }
        let ctm = self.state_stack.current().ctm;
        // Half the line width on the page. ~keep
        let reach = self.state_stack.current().line_width / 2.0 * ctm.a.hypot(ctm.b).max(ctm.c.hypot(ctm.d));
        // Text still in the `TJ` buffer was painted before this operator. ~keep
        let order = self.cover_order();
        // A hidden marked-content scope still changes graphics state, but its paints show nothing.
        let visible = !self.inside_excluded_layer;
        let (fill_hides, stroke_hides) = (visible && self.paint_hides(false), visible && self.paint_hides(true));
        let paint = &mut self.placed_paint;
        match op {
            Operator::InlineImage { .. } if fill_hides => paint.cover(order, unit_square(&ctm)),
            // A shading paints all of the clip. ~keep
            Operator::PaintShading { .. } if fill_hides => paint.cover(order, EVERYWHERE),
            _ => {}
        }
        if matches!(
            op,
            Operator::CloseStroke | Operator::CloseFillStroke | Operator::CloseFillStrokeEvenOdd | Operator::ClosePath
        ) && let Some((first, current)) = paint.pen
        {
            paint
                .segments
                .push((ClipBox::at(current).with(ClipBox::at(first)), Some((current, first))));
            paint.pen = Some((first, first));
        }
        if matches!(
            op,
            Operator::Fill
                | Operator::FillEvenOdd
                | Operator::FillStroke
                | Operator::FillStrokeEvenOdd
                | Operator::CloseFillStroke
                | Operator::CloseFillStrokeEvenOdd
        ) && fill_hides
            && let Some(path) = paint.path
        {
            let even_odd = matches!(
                op,
                Operator::FillEvenOdd | Operator::FillStrokeEvenOdd | Operator::CloseFillStrokeEvenOdd
            );
            let outline = paint.fill_outline(even_odd);
            paint.cover_outlined(order, path, outline);
        }
        if matches!(
            op,
            Operator::Stroke
                | Operator::CloseStroke
                | Operator::FillStroke
                | Operator::FillStrokeEvenOdd
                | Operator::CloseFillStroke
                | Operator::CloseFillStrokeEvenOdd
        ) && stroke_hides
        {
            for (segment, line) in std::mem::take(&mut paint.segments) {
                let outline = line.map(|(from, to)| Outline::Line { from, to, reach });
                paint.cover_outlined(order, segment.grown(reach), outline);
                paint.segments.push((segment, line));
            }
        }
        paint.follow(op, &ctm);
        let mut extend = |points: &[(f32, f32)]| {
            for &(x, y) in points {
                let point = ClipBox::at(ctm.transform_point(x, y));
                paint.path = Some(paint.path.map_or(point, |path| path.with(point)));
            }
        };
        match *op {
            Operator::MoveTo { x, y } | Operator::LineTo { x, y } => extend(&[(x, y)]),
            Operator::CurveTo { x1, y1, x2, y2, x3, y3 } => extend(&[(x1, y1), (x2, y2), (x3, y3)]),
            Operator::CurveToV { x2, y2, x3, y3 } => extend(&[(x2, y2), (x3, y3)]),
            Operator::CurveToY { x1, y1, x3, y3 } => extend(&[(x1, y1), (x3, y3)]),
            Operator::Rectangle { x, y, width, height } => {
                extend(&[(x, y), (x + width, y), (x + width, y + height), (x, y + height)]);
            }
            Operator::ClipNonZero => paint.pending_clip = Some(false),
            Operator::ClipEvenOdd => paint.pending_clip = Some(true),
            Operator::EndPath
            | Operator::Stroke
            | Operator::CloseStroke
            | Operator::Fill
            | Operator::FillEvenOdd
            | Operator::CloseFillStroke
            | Operator::FillStroke
            | Operator::FillStrokeEvenOdd
            | Operator::CloseFillStrokeEvenOdd => {
                let path = paint.path.take();
                paint.segments.clear();
                paint.pen = None;
                if let Some(even_odd) = paint.pending_clip.take()
                    && let Some(path) = path
                {
                    // Text still in the `TJ` buffer was painted under the clip before this one. ~keep
                    self.flush_tj_span_buffer()?;
                    let paint = &mut self.placed_paint;
                    paint.clip_to_outline(even_odd);
                    paint.state.clip = Some(paint.state.clip.map_or(path, |clip| clip.within(path)));
                }
                self.placed_paint.outline.clear();
                self.placed_paint.outline_points = 0;
            }
            _ => {}
        }
        Ok(())
    }

    /// The number of glyph runs painted before the operator in hand.
    fn cover_order(&self) -> usize {
        self.span_sequence_counter + usize::from(self.tj_span_buffer.is_some())
    }

    /// Note a picture that an XObject paints over the unit square.
    pub(super) fn cover_with_image(&mut self) {
        let square = unit_square(&self.state_stack.current().ctm);
        let order = self.cover_order();
        if !self.inside_excluded_layer && self.paint_hides(false) {
            self.placed_paint.cover(order, square);
        }
    }

    /// If only a Form holds the tag, visibility still needs paint from the start of the page.
    pub(super) fn a_form_holds_the_tag(&self, content: &[u8]) -> bool {
        let (Some(doc), Some(resources)) = (self.document, self.resources.as_ref()) else {
            return false;
        };
        Self::forms_hold_the_tag(doc, content, resources).unwrap_or(false)
    }

    /// Whether text emitted now is judged: placed text. Vertical text is not: a glyph box here runs
    /// along a horizontal baseline. The read that judges takes no text of render modes 3 and 7. ~keep
    pub(super) fn judges_placed_text(&self) -> bool {
        let state = self.state_stack.current();
        self.placed_paint.track && self.inside_placed_pdf && state.text_wmode == 0
    }

    /// Read the line width that a `gs` sets: it widens a stroke that can cover text. ~keep
    pub(super) fn track_ext_g_state(&mut self, name: &str) {
        let read = self.document.zip(self.resources.as_ref()).and_then(|(doc, resources)| {
            let load = |object: &Object| match object.as_reference() {
                Some(reference) => doc.load_object(reference).ok(),
                None => Some(object.clone()),
            };
            let state = load(resources)
                .and_then(|r| r.as_dict().and_then(|d| d.get("ExtGState")).and_then(&load))
                .and_then(|s| s.as_dict().and_then(|d| d.get(name)).and_then(&load))?;
            let dict = state.as_dict()?;
            let number = |key: &str| {
                dict.get(key)
                    .and_then(&load)
                    .and_then(|value| value.as_real().or_else(|| value.as_integer().map(|value| value as f64)))
            };
            let blend = dict.get("BM").and_then(&load).and_then(|value| match value.as_array() {
                Some(modes) => modes
                    .first()
                    .and_then(&load)
                    .and_then(|mode| mode.as_name().map(str::to_string)),
                None => value.as_name().map(str::to_string),
            });
            Some((number("LW"), number("ca"), number("CA"), blend))
        });
        let Some((width, fill, stroke, blend)) = read else {
            return;
        };
        let state = self.state_stack.current_mut();
        if let Some(width) = width {
            state.line_width = width as f32;
        }
        // The alpha and the blend mode say whether a paint hides what lies under it. ~keep
        if let Some(fill) = fill {
            state.fill_alpha = fill as f32;
        }
        if let Some(stroke) = stroke {
            state.stroke_alpha = stroke as f32;
        }
        if let Some(blend) = blend {
            state.blend_mode = blend;
        }
    }

    /// Whether a paint in the graphics state in hand hides what lies under it: it is opaque and replaces
    /// the colour under it.
    fn paint_hides(&self, stroke: bool) -> bool {
        let state = self.state_stack.current();
        let alpha = if stroke { state.stroke_alpha } else { state.fill_alpha };
        alpha >= 1.0 && matches!(state.blend_mode.as_str(), "Normal" | "Compatible")
    }

    /// In a read that judges placed text by what the page shows, keep the placed spans only, without the
    /// glyphs that a clip path cuts off or a later paint covers. The page's own text is what the first read gives: the two reads
    /// can put one glyph of it at two places, and it would then count as added. ~keep
    pub(super) fn keep_shown_placed_spans(&mut self) {
        let noted = std::mem::take(&mut self.placed_paint.spans);
        let document = self.document;
        if !document.is_some_and(|document| document.judges_placed_visibility(false)) {
            return;
        }
        let stopped = || document.is_some_and(|document| document.limits().check_interrupt().is_err());
        self.placed_paint.placed = Some(noted.keys().copied().collect());
        for span in std::mem::take(&mut self.spans) {
            // A stopped read searches no more covers, so it shows nothing more. ~keep
            if stopped() {
                break;
            }
            // The page's own text stays until the doubles are removed. ~keep
            let Some(paint) = noted.get(&span.sequence) else {
                self.spans.push(span);
                continue;
            };
            if paint.shape.is_none() && self.placed_paint.covers.is_empty() {
                self.spans.push(
                    VisibleFragment {
                        span,
                        source: paint.source,
                    }
                    .into_span(),
                );
                continue;
            }
            self.spans.extend(
                self.placed_paint
                    .keep_visible_pieces(span, paint)
                    .into_iter()
                    .map(VisibleFragment::into_span),
            );
        }
    }

    /// Take the `TJ` offset that follows the last glyph out of a judged span: the glyph is judged by its own
    /// cell. `advance` and `width` are that offset as the span's box and its glyph widths hold it.
    pub(super) fn trim_offset_after_last_glyph(&self, span: &mut TextSpan, advance: f32, width: f32) {
        if !self.judges_placed_text() {
            return;
        }
        trim_after_last_glyph(span, advance, width, 1);
    }
}

/// Take `advance` off the end of the span's box and `width` off its last glyph, which stands for `letters`.
pub(super) fn trim_after_last_glyph(span: &mut TextSpan, advance: f32, width: f32, letters: usize) {
    // The glyph widths and the rooms are recorded for one box: record them again for the trimmed one. ~keep
    let rooms = span.ink_rooms().to_vec();
    let (ink, glyphs) = (span.ink_x_range(), span.glyph_widths().map(<[f32]>::to_vec));
    span.bbox.width = (span.bbox.width - advance).max(0.0);
    super::widen_last_glyph(&mut span.char_widths, -width, letters);
    if let Some(glyphs) = glyphs {
        span.set_ink_and_glyph_widths(ink, glyphs);
    }
    span.set_ink_rooms(rooms);
}

/// The parts of `span` whose glyphs show. `shows` reads where a glyph starts and ends on the advance.
fn shown_pieces(
    span: TextSpan,
    rendering: &Matrix,
    advance: f32,
    source: Option<FormGlyphSource>,
    shows: impl Fn(f32, f32) -> bool,
) -> Vec<VisibleFragment> {
    let chars: Vec<char> = span.text.chars().collect();
    let widths = if span.char_widths.len() == chars.len() && span.char_widths.iter().sum::<f32>() > 0.0 {
        span.char_widths.clone()
    } else {
        vec![1.0; chars.len()]
    };
    let total: f32 = widths.iter().sum();
    // Where each glyph starts, as a share of the advance of the span. ~keep
    let mut edges = vec![0.0];
    for width in &widths {
        edges.push(edges[edges.len() - 1] + width / total);
    }
    let shown = |index: usize| shows(advance * edges[index], advance * edges[index + 1]);
    let shown: Vec<bool> = (0..chars.len()).map(shown).collect();
    if !shown.contains(&false) {
        return vec![VisibleFragment { span, source }];
    }
    // A word is one piece: it shows when most of its glyphs show. The whitespace after it goes with it. ~keep
    let visible_tail = shown.iter().rev().take_while(|&&visible| visible).count();
    let mut shown = shown;
    let (mut start, mut whole) = (0, false);
    for run in chars.chunk_by(|one, other| one.is_whitespace() == other.is_whitespace()) {
        let range = start..start + run.len();
        start = range.end;
        if !run[0].is_whitespace() {
            whole = shown[range.clone()].iter().filter(|&&glyph| glyph).count() * 2 > run.len();
        }
        shown[range].fill(whole);
    }
    if !shown.contains(&false) {
        return vec![VisibleFragment { span, source }];
    }
    let scale = rendering.advance_scale().max(f32::EPSILON);
    let mut pieces = Vec::new();
    let mut start = 0;
    for run in shown.chunk_by(|a, b| a == b) {
        let range = start..start + run.len();
        start = range.end;
        if !run[0] {
            continue;
        }
        let mut piece = span.clone();
        let offset = advance * edges[range.start] / scale;
        piece.bbox.x += offset * rendering.a;
        piece.bbox.y += offset * rendering.b;
        piece.bbox.width = advance * (edges[range.end] - edges[range.start]);
        piece.text = chars[range.clone()].iter().collect();
        if span.char_widths.len() == chars.len() {
            piece.char_widths = span.char_widths[range.clone()].to_vec();
        }
        if span.char_x_offsets.len() == chars.len() {
            piece.char_x_offsets = span.char_x_offsets[range.clone()].to_vec();
        }
        if range.end == chars.len() && range.len() <= visible_tail {
            piece.keep_visible_terminal_digits(&span, range.start);
        }
        pieces.push(VisibleFragment {
            span: piece,
            source: source.and_then(|source| source.slice(range)),
        });
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_form_glyph_sources(stream: &[u8]) -> TextExtractor<'static> {
        let mut extractor = TextExtractor::new();
        extractor.extract_spans = true;
        extractor.xobject_depth = 1;
        extractor.inside_placed_pdf = true;
        extractor.placed_paint.track = true;
        extractor.add_font("F1".to_owned(), super::super::tests::create_test_font());
        extractor
            .walk_form_content_stream(stream, ObjectRef::new(42, 0))
            .unwrap();
        extractor
    }

    #[test]
    fn placed_tj_flushes_retain_the_terminal_digits_source_font() {
        let shows = [
            b"BT /F1 10 Tf 10 10 Td (17) Tj ET".as_slice(),
            b"BT /F1 10 Tf 10 10 Td [(17)] TJ ET",
        ];
        let retained = shows.map(|stream| {
            let extractor = read_form_glyph_sources(stream);
            assert_eq!(extractor.spans.len(), 1);
            let appended = &extractor.spans[0];
            assert_eq!(appended.text, "17");
            assert_eq!(appended.glyph_widths().map(<[f32]>::len), Some(2));

            let mut merged = appended.clone();
            merged.text = "Row 17".into();
            merged.set_ink_x_range(appended.ink_x_range());
            merged.keep_appended_terminal_digits(appended);
            merged.terminal_digit_pair().map(|digits| digits.base_font.to_string())
        });
        assert_eq!(
            retained,
            [Some("Times-Roman".to_owned()), Some("Times-Roman".to_owned())]
        );
    }

    #[test]
    fn visibility_keeps_measured_terminal_digits_after_covering_a_prefix() {
        for show in ["(X 17) Tj", "[(X 17)] TJ"] {
            let stream = format!("BT /F1 10 Tf 1 Tc 10 10 Td {show} ET");
            let mut extractor = read_form_glyph_sources(stream.as_bytes());
            assert_eq!(extractor.spans.len(), 1);
            let original = extractor.spans.pop().unwrap();
            assert_eq!(original.text, "X 17");
            let ink = original.ink_x_range().unwrap();
            let digit_start = original.bbox.x + original.char_widths[..2].iter().sum::<f32>();
            let widths = original.glyph_widths().unwrap()[2..].to_vec();
            let paint = extractor.placed_paint.spans[&original.sequence];
            extractor.placed_paint.cover(
                extractor.span_sequence_counter,
                ClipBox {
                    min_x: 0.0,
                    min_y: 0.0,
                    max_x: digit_start,
                    max_y: 100.0,
                },
            );

            let visible = extractor.placed_paint.keep_visible_pieces(original, &paint);
            assert_eq!(visible.len(), 1, "{show}");
            let digits = &visible[0].span;
            assert_eq!(digits.text, "17", "{show}");
            let (start, end) = digits.ink_x_range().expect("visible digits retain their measured ink");
            assert!((start - digit_start).abs() < 0.001, "{show}");
            assert_eq!(end, ink.1, "{show}");
            assert_eq!(digits.glyph_widths(), Some(widths.as_slice()), "{show}");

            let mut merged = digits.clone();
            merged.text = "Row 17".into();
            merged.set_ink_x_range(digits.ink_x_range());
            merged.keep_appended_terminal_digits(digits);
            let evidence = merged
                .terminal_digit_pair()
                .expect("the visible suffix keeps its source font");
            assert_eq!(evidence.base_font.as_str(), "Times-Roman", "{show}");
        }
    }

    #[test]
    fn visibility_does_not_certify_an_occluded_digit_kept_by_word_voting() {
        let mut extractor = read_form_glyph_sources(b"BT /F1 10 Tf 1 Tc 10 10 Td (X 123) Tj ET");
        assert_eq!(extractor.spans.len(), 1);
        let original = extractor.spans.pop().unwrap();
        assert_eq!(original.text, "X 123");
        assert_eq!(original.glyph_widths().map(<[f32]>::len), Some(5));
        let digit_start = original.bbox.x + original.char_widths[..2].iter().sum::<f32>();
        let last_start = original.bbox.x + original.char_widths[..4].iter().sum::<f32>();
        let paint = extractor.placed_paint.spans[&original.sequence];
        for (min_x, max_x) in [(0.0, digit_start), (last_start - 0.001, 100.0)] {
            extractor.placed_paint.cover(
                extractor.span_sequence_counter,
                ClipBox {
                    min_x,
                    min_y: 0.0,
                    max_x,
                    max_y: 100.0,
                },
            );
        }

        let visible = extractor.placed_paint.keep_visible_pieces(original, &paint);
        assert_eq!(visible.len(), 1);
        let digits = &visible[0].span;
        assert_eq!(digits.text, "123");
        assert!(digits.ink_x_range().is_none());
        assert!(digits.glyph_widths().is_none());
    }

    #[test]
    fn direct_form_glyph_identity_survives_suppression_and_both_clips() {
        use super::super::form_bbox_clip::FormBBoxClip;

        for render_mode in [0, 3] {
            let stream = format!(
                "BT /F1 10 Tf {render_mode} Tr (skip) Tj ET \
                 BT /F1 10 Tf 0 Tr 10 10 Td (ABC DEF GHI) Tj ET"
            );
            let mut extractor = read_form_glyph_sources(stream.as_bytes());
            assert_eq!(extractor.spans.len(), if render_mode == 3 { 1 } else { 2 });
            let index = extractor.spans.len() - 1;
            let source = FormGlyphSource {
                form: ObjectRef::new(42, 0),
                operator: 9,
                start: 0,
                len: 11,
            };
            let span = &extractor.spans[index];
            assert_eq!(span.text, "ABC DEF GHI");
            assert_eq!(extractor.placed_paint.spans[&span.sequence].source, Some(source));
            let left = span.bbox.x + span.char_widths[0];
            let bbox = FormBBoxClip::new([left, 0.0, 600.0, 100.0], &Matrix::identity()).unwrap();
            extractor.clip_form_spans_to_bbox(index, &bbox);

            let span = extractor.spans.pop().unwrap();
            assert_eq!(span.text, "BC DEF GHI");
            let paint = extractor.placed_paint.spans[&span.sequence];
            assert_eq!(
                paint.source,
                Some(FormGlyphSource {
                    start: 1,
                    len: 10,
                    ..source
                })
            );
            let left_of = |index| span.bbox.x + span.char_widths[..index].iter().sum::<f32>();
            extractor.placed_paint.cover(
                extractor.span_sequence_counter,
                ClipBox {
                    min_x: left_of(3),
                    min_y: 0.0,
                    max_x: left_of(6),
                    max_y: 100.0,
                },
            );
            let pieces = extractor.placed_paint.keep_visible_pieces(span, &paint);
            let tagged: Vec<_> = pieces
                .iter()
                .map(|piece| (piece.span.text.as_str(), piece.source))
                .collect();
            assert_eq!(
                tagged,
                [
                    (
                        "BC ",
                        Some(FormGlyphSource {
                            start: 1,
                            len: 3,
                            ..source
                        })
                    ),
                    (
                        "GHI",
                        Some(FormGlyphSource {
                            start: 8,
                            len: 3,
                            ..source
                        })
                    ),
                ]
            );
        }
    }

    #[test]
    fn combined_or_non_ascii_form_shows_have_no_source_identity() {
        for stream in [
            b"BT /F1 10 Tf (abc) Tj (def) Tj ET".as_slice(),
            b"BT /F1 10 Tf (caf\\351) Tj ET".as_slice(),
        ] {
            let extractor = read_form_glyph_sources(stream);
            assert!(!extractor.spans.is_empty());
            for span in extractor.spans {
                assert!(extractor.placed_paint.spans[&span.sequence].source.is_none());
            }
        }
    }

    #[test]
    fn replay_cover_transaction_commits_complete_paints_and_clips() {
        let limits = crate::limits::ResourceLimits::default();
        let mut extractor = TextExtractor::new();
        extractor.placed_paint.track = true;
        extractor.span_sequence_counter = 10;
        let frame = extractor.placed_paint.enter_isolated();
        let completed = extractor
            .replay_form_covers(b"0 0 10 10 re W n 0 0 50 50 re f", &limits)
            .unwrap();
        extractor.placed_paint.leave_isolated(frame);

        assert!(completed);
        let paint = &extractor.placed_paint;
        assert!(paint.covers.hide(test_glyph_box(5.0, 5.0), 0, &paint.shapes));
        assert!(!paint.covers.hide(test_glyph_box(20.0, 20.0), 0, &paint.shapes));
        assert_eq!(paint.shapes.len(), 1);
    }

    #[test]
    fn replay_cover_transaction_rolls_back_an_incomplete_walk() {
        let limits = crate::limits::ResourceLimits::default().with_max_operators(5);
        let mut extractor = TextExtractor::new();
        extractor.placed_paint.track = true;
        extractor.span_sequence_counter = 10;
        let caller_path = ClipBox {
            min_x: 70.0,
            min_y: 70.0,
            max_x: 80.0,
            max_y: 80.0,
        };
        extractor.placed_paint.path = Some(caller_path);
        extractor.placed_paint.cover(1, caller_path);
        let frame = extractor.placed_paint.enter_isolated();
        // The cap is reached after a clip and a fill, before the final q/Q.
        let result = extractor.replay_form_covers(b"0 0 10 10 re W n 0 0 50 50 re f q Q", &limits);
        extractor.placed_paint.leave_isolated(frame);

        assert!(result.is_err());
        let paint = &extractor.placed_paint;
        assert!(paint.shapes.is_empty());
        assert!(!paint.covers.hide(test_glyph_box(5.0, 5.0), 0, &paint.shapes));
        assert!(paint.covers.hide(test_glyph_box(75.0, 75.0), 0, &paint.shapes));
        let path = paint.path.expect("caller path");
        assert!(path.holds_exactly(75.0, 75.0));
        assert!(!path.holds_exactly(5.0, 5.0));
        assert!(extractor.spans.is_empty());
        assert_eq!(extractor.placed_hold_groups, 0);
    }

    fn test_glyph_box(x: f32, y: f32) -> ClipBox {
        ClipBox {
            min_x: x - 0.5,
            min_y: y - 0.5,
            max_x: x + 0.5,
            max_y: y + 0.5,
        }
    }

    #[test]
    fn form_bbox_fragments_keep_the_original_clip_and_paint_order() {
        use super::super::form_bbox_clip::FormBBoxClip;

        let matrix = Matrix::identity();
        let bbox = FormBBoxClip::new([0.0, 0.0, 50.0, 30.0], &matrix).unwrap();
        for (draw_clip_width, later_cover, expected) in [(50.0, false, "ac"), (20.0, false, "a"), (50.0, true, "a")] {
            let mut extractor = TextExtractor::new();
            extractor.placed_paint.track = true;
            extractor.span_sequence_counter = 3;
            // A text run can leave the BBox and return when its pen moves back.
            extractor.spans.push(TextSpan {
                text: "abc".into(),
                bbox: crate::geometry::Rect::new(10.0, 10.0, 96.0, 10.0),
                char_widths: vec![6.0; 3],
                char_x_offsets: vec![10.0, 100.0, 30.0],
                sequence: 2,
                ..TextSpan::default()
            });

            let frame = extractor.placed_paint.enter_isolated();
            extractor
                .track_clip(&Operator::Rectangle {
                    x: 0.0,
                    y: 0.0,
                    width: draw_clip_width,
                    height: 30.0,
                })
                .unwrap();
            extractor.track_clip(&Operator::ClipNonZero).unwrap();
            extractor.track_clip(&Operator::EndPath).unwrap();
            extractor.placed_paint.note_span(2, &matrix, None);
            extractor.placed_paint.leave_isolated(frame);
            if later_cover {
                // This was painted after the original span but before its new
                // fragment sequence was assigned at the end of the Form.
                extractor.placed_paint.cover(
                    3,
                    ClipBox {
                        min_x: 28.0,
                        min_y: 0.0,
                        max_x: 44.0,
                        max_y: 30.0,
                    },
                );
            }
            extractor.clip_form_spans_to_bbox(0, &bbox);
            assert_eq!(extractor.spans.len(), 2);
            assert_eq!(extractor.spans[0].sequence, 2);
            assert_eq!(extractor.spans[1].sequence, 3);

            let visible = std::mem::take(&mut extractor.spans)
                .into_iter()
                .flat_map(|span| {
                    let paint = extractor
                        .placed_paint
                        .spans
                        .get(&span.sequence)
                        .expect("fragment provenance");
                    extractor.placed_paint.keep_visible_pieces(span, paint)
                })
                .map(|fragment| fragment.into_span().text)
                .collect::<String>();
            assert_eq!(
                visible, expected,
                "clip width {draw_clip_width}, later cover {later_cover}"
            );
        }
    }

    #[test]
    fn replay_entry_requires_room_in_the_independent_paint_stack() {
        let mut paint = PlacedPaint::new(true);
        let capacity = crate::content::graphics_state::MAX_GRAPHICS_STATE_DEPTH;
        for _ in 0..capacity - 1 - 17 {
            paint.save();
        }
        assert!(paint.plain_replay_entry(17));
        paint.save();
        assert!(!paint.plain_replay_entry(17));
        for _ in 0..18 {
            paint.save();
        }
        assert!(!paint.plain_replay_entry(1));
        paint.restore();
        assert!(!paint.plain_replay_entry(1));
    }

    #[test]
    fn paint_snapshots_are_disabled_or_bounded_like_the_graphics_stack() {
        let depth = crate::content::graphics_state::MAX_GRAPHICS_STATE_DEPTH;
        let mut paint = PlacedPaint::new(false);
        for _ in 0..depth * 2 {
            paint.save();
        }
        assert!(paint.saved.is_empty());
        assert_eq!(paint.overflow, 0);
        let frame = paint.enter_isolated();
        paint.leave_isolated(frame);
        assert!(paint.saved.is_empty());

        paint.track = true;
        for _ in 0..depth * 2 {
            paint.save();
        }
        assert_eq!(paint.saved.len(), depth - 1);
        assert_eq!(paint.overflow, depth + 1);
        paint.state.off = true;
        let frame = paint.enter_isolated();
        paint.state.off = false;
        paint.save();
        paint.leave_isolated(frame);
        assert!(paint.state.off);
        for _ in 0..depth * 2 {
            paint.restore();
        }
        assert!(paint.saved.is_empty());
        assert_eq!(paint.overflow, 0);
        assert!(!paint.state.off);
    }

    #[test]
    fn a_tracked_nested_form_keeps_untracked_outer_bounds_and_layer() {
        let glyph = |x, y| ClipBox {
            min_x: x,
            min_y: y,
            max_x: x + 2.0,
            max_y: y + 2.0,
        };
        for hidden in [false, true] {
            let mut paint = PlacedPaint::new(false);
            let outer = paint.enter_isolated();
            paint.enter_form(Some([0.0, 0.0, 50.0, 50.0]), &Matrix::identity());
            paint.state.off = hidden;
            paint.save();
            assert!(paint.saved.is_empty());

            paint.track = true;
            let inner = paint.enter_isolated();
            paint.enter_form(Some([0.0, 0.0, 100.0, 100.0]), &Matrix::identity());
            paint.cover(
                1,
                ClipBox {
                    min_x: 0.0,
                    min_y: 0.0,
                    max_x: 100.0,
                    max_y: 100.0,
                },
            );
            assert_eq!(paint.covers.hide(glyph(10.0, 10.0), 0, &paint.shapes), !hidden);
            assert!(!paint.covers.hide(glyph(75.0, 75.0), 0, &paint.shapes));
            paint.leave_isolated(inner);
            paint.track = false;
            paint.leave_isolated(outer);
            assert!(paint.state.frame.is_none());
            assert!(!paint.state.off);
            assert!(paint.saved.is_empty());
        }
    }

    /// The next number of a fixed sequence, from 0 to 1.
    fn next(state: &mut u64) -> f32 {
        *state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (*state >> 40) as f32 / (1_u64 << 24) as f32
    }

    fn boxed(state: &mut u64, extents: &[f32]) -> ClipBox {
        let x = next(state) * 1400.0 - 100.0;
        let y = next(state) * 1800.0 - 100.0;
        let mut extent =
            || extents[(next(state) * extents.len() as f32) as usize % extents.len()] * (0.5 + next(state));
        let (width, height) = (extent(), extent());
        ClipBox {
            min_x: x,
            min_y: y,
            max_x: x + width,
            max_y: y + height,
        }
    }

    /// A cover can start past a cell edge that its glyph starts before. ~keep
    #[test]
    fn a_cover_that_starts_in_the_next_cell_hides_its_glyph() {
        let boxed = |min_x, min_y, max_x, max_y| ClipBox {
            min_x,
            min_y,
            max_x,
            max_y,
        };
        let mut covers = Covers::default();
        covers.push(1, boxed(8.0, 8.0, 15.0, 15.0), None, None);
        assert!(covers.hide(boxed(7.8, 7.8, 14.8, 14.8), 0, &[]));
    }

    /// The index answers as a search through every cover does, for boxes of every cell size, for boxes past
    /// the largest, and for boxes off the page.
    #[test]
    fn the_cover_index_answers_as_a_search_through_every_cover() {
        let extents = [0.0, 0.5, 4.0, 8.0, 30.0, 64.0, 200.0, 512.0, 900.0, 3000.0];
        let mut state = 4791;
        let mut covers = Covers::default();
        let mut all = Vec::new();
        for order in 0..3000 {
            let cover = boxed(&mut state, &extents);
            covers.push(order / 3, cover, None, None);
            all.push((order / 3, cover));
        }
        let mut hidden = 0;
        for step in 0..6000 {
            // Half of the glyphs stand on a cover, so that both answers come up often.
            let glyph = if step % 2 == 0 {
                boxed(&mut state, &[0.5, 4.0, 12.0, 90.0])
            } else {
                let (_, cover) = all[step % all.len()];
                let shift = (next(&mut state) - 0.5) * 2.0;
                ClipBox {
                    min_x: cover.min_x + shift,
                    min_y: cover.min_y + shift,
                    max_x: cover.min_x + shift + 5.0,
                    max_y: cover.min_y + shift + 8.0,
                }
            };
            let order = step % 1100;
            let (x, y) = ((glyph.min_x + glyph.max_x) / 2.0, (glyph.min_y + glyph.max_y) / 2.0);
            let expected = all
                .iter()
                .any(|&(later, cover)| later > order && cover.has_area() && cover.holds_exactly(x, y));
            assert_eq!(covers.hide(glyph, order, &[]), expected, "{glyph:?} after {order}");
            hidden += usize::from(expected);
        }
        assert!((600..5400).contains(&hidden), "{hidden}");
    }
}
