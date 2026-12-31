//! Clip spans and glyphs at a Form XObject `/BBox` (ISO 32000-1 §8.10.1).
//!
//! A form's `/BBox` clips its painting: glyphs outside the box do not show.
//! The clip decides per glyph (by the glyph's centre in form space) and cuts
//! each run's text, widths, positions, inferred spaces, styles and box down to
//! the glyphs the box keeps. Turned, mirrored and vertical runs use their own
//! physical geometry. Runs are cut before the form span cache is written, so a
//! cached form holds the cut run and can be cut again under an enclosing form's
//! box.

use super::*;
use crate::geometry::Point;

/// Page-space tolerance (points) for glyphs sitting on the clip edge. Conformant
/// clipping is exact; this only guards float rounding, far below any real margin. ~keep
const PAGE_TOLERANCE: f32 = 1.0;

/// Form-to-page CTM inverted for the point-in-BBox test.
struct InverseCtm {
    a: f32,
    b: f32,
    c: f32,
    d: f32,
    tx: f32,
    ty: f32,
}

impl InverseCtm {
    fn of(ctm: &Matrix) -> Option<Self> {
        let det = ctm.a * ctm.d - ctm.b * ctm.c;
        if !det.is_finite() || det.abs() <= 1e-12 {
            return None;
        }
        let inv = 1.0 / det;
        Some(Self {
            a: ctm.d * inv,
            b: -ctm.b * inv,
            c: -ctm.c * inv,
            d: ctm.a * inv,
            tx: ctm.e,
            ty: ctm.f,
        })
    }

    fn form_point(&self, point: Point) -> Point {
        let dx = point.x - self.tx;
        let dy = point.y - self.ty;
        Point {
            x: self.a * dx + self.c * dy,
            y: self.b * dx + self.d * dy,
        }
    }
}

/// One Form XObject `/BBox` mapped into page space.
pub(super) struct FormBBoxClip {
    bbox: [f32; 4],
    inverse: Option<InverseCtm>,
    /// Page-space axis-aligned hull of the BBox, used only when the CTM is degenerate.
    page_bounds: [f32; 4],
    form_tolerance: f32,
}

impl FormBBoxClip {
    /// Build a clip for `bbox` ([x0, y0, x1, y1], form space) under `ctm`.
    /// Returns `None` when the box is empty or its mapped corners are not finite.
    pub(super) fn new(bbox: [f32; 4], ctm: &Matrix) -> Option<Self> {
        let [bx0, by0, bx1, by1] = bbox;
        if !(bx1 > bx0 && by1 > by0) {
            return None;
        }
        let corners = [
            ctm.transform_point(bx0, by0),
            ctm.transform_point(bx1, by0),
            ctm.transform_point(bx1, by1),
            ctm.transform_point(bx0, by1),
        ];
        if corners.iter().any(|p| !p.x.is_finite() || !p.y.is_finite()) {
            return None;
        }
        let min_x = corners.iter().map(|p| p.x).fold(f32::INFINITY, f32::min);
        let max_x = corners.iter().map(|p| p.x).fold(f32::NEG_INFINITY, f32::max);
        let min_y = corners.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
        let max_y = corners.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
        if !(min_x.is_finite() && max_x.is_finite() && min_y.is_finite() && max_y.is_finite()) {
            return None;
        }
        let inverse = InverseCtm::of(ctm);
        let area_scale = (ctm.a * ctm.d - ctm.b * ctm.c).abs().sqrt();
        let form_tolerance = if inverse.is_some() && area_scale.is_finite() && area_scale > 1e-6 {
            PAGE_TOLERANCE / area_scale
        } else {
            PAGE_TOLERANCE
        };
        Some(Self {
            bbox,
            inverse,
            page_bounds: [min_x, min_y, max_x, max_y],
            form_tolerance,
        })
    }

    /// Page-space area of the axis-aligned BBox hull, for the content-wrapper check.
    pub(super) fn page_clip_area(&self) -> f32 {
        let [min_x, min_y, max_x, max_y] = self.page_bounds;
        (max_x - min_x) * (max_y - min_y)
    }

    fn point_inside(&self, point: Point) -> bool {
        if let Some(inverse) = &self.inverse {
            let [bx0, by0, bx1, by1] = self.bbox;
            let form_point = inverse.form_point(point);
            let tol = self.form_tolerance;
            form_point.x >= bx0 - tol
                && form_point.x <= bx1 + tol
                && form_point.y >= by0 - tol
                && form_point.y <= by1 + tol
        } else {
            let [min_x, min_y, max_x, max_y] = self.page_bounds;
            point.x >= min_x - PAGE_TOLERANCE
                && point.x <= max_x + PAGE_TOLERANCE
                && point.y >= min_y - PAGE_TOLERANCE
                && point.y <= max_y + PAGE_TOLERANCE
        }
    }

    fn rect_corners(rect: &Rect) -> [Point; 4] {
        let x0 = rect.x.min(rect.x + rect.width);
        let x1 = rect.x.max(rect.x + rect.width);
        let y0 = rect.y.min(rect.y + rect.height);
        let y1 = rect.y.max(rect.y + rect.height);
        [
            Point { x: x0, y: y0 },
            Point { x: x1, y: y0 },
            Point { x: x1, y: y1 },
            Point { x: x0, y: y1 },
        ]
    }

    fn rect_inside(&self, rect: &Rect) -> bool {
        Self::rect_corners(rect).iter().all(|&corner| self.point_inside(corner))
    }

    fn rect_disjoint(&self, rect: &Rect) -> bool {
        if let Some(inverse) = &self.inverse {
            let mut min_x = f32::INFINITY;
            let mut min_y = f32::INFINITY;
            let mut max_x = f32::NEG_INFINITY;
            let mut max_y = f32::NEG_INFINITY;
            for corner in Self::rect_corners(rect) {
                let mapped = inverse.form_point(corner);
                min_x = min_x.min(mapped.x);
                min_y = min_y.min(mapped.y);
                max_x = max_x.max(mapped.x);
                max_y = max_y.max(mapped.y);
            }
            let [bx0, by0, bx1, by1] = self.bbox;
            let tol = self.form_tolerance;
            max_x < bx0 - tol || min_x > bx1 + tol || max_y < by0 - tol || min_y > by1 + tol
        } else {
            let [min_x, min_y, max_x, max_y] = self.page_bounds;
            let x0 = rect.x.min(rect.x + rect.width);
            let x1 = rect.x.max(rect.x + rect.width);
            let y0 = rect.y.min(rect.y + rect.height);
            let y1 = rect.y.max(rect.y + rect.height);
            x1 < min_x - PAGE_TOLERANCE
                || x0 > max_x + PAGE_TOLERANCE
                || y1 < min_y - PAGE_TOLERANCE
                || y0 > max_y + PAGE_TOLERANCE
        }
    }

    /// The span's page-space hull when its run-frame box is non-negative. A
    /// negative run width folds a trailing `TJ` pull-back into the box and no
    /// longer bounds the drawn glyphs, so callers fall back to the glyph layout. ~keep
    fn hull(span: &TextSpan) -> Option<Rect> {
        if !span.bbox.width.is_finite() || span.bbox.width < 0.0 {
            return None;
        }
        let hull = span.page_bbox();
        (hull.width.is_finite() && hull.height.is_finite()).then_some(hull)
    }

    /// Whether the span's run-frame box still covers its visible glyphs. A last glyph whose
    /// recorded advance is smaller than its own width was pulled back by spacing or a trailing
    /// `TJ` offset; its box ends before the drawn glyphs. ~keep
    fn hull_is_trustworthy(span: &TextSpan) -> bool {
        let count = span.text.chars().count();
        let (Some(glyphs), true) = (span.glyph_widths(), span.char_widths.len() == count) else {
            return true;
        };
        glyphs.len() != count || span.char_widths.last() >= glyphs.last()
    }

    /// Whether `span` has any glyph outside the box and so must be cut or dropped.
    pub(super) fn span_needs_clip(&self, span: &TextSpan) -> bool {
        if span.text.is_empty() {
            return false;
        }
        if let Some(hull) = Self::hull(span).filter(|_| Self::hull_is_trustworthy(span)) {
            if self.rect_inside(&hull) {
                return false;
            }
            if self.rect_disjoint(&hull) {
                return true;
            }
        }
        let count = span.text.chars().count();
        GlyphLayout::for_span(span, count)
            .inside(span, self)
            .iter()
            .any(|&inside| !inside)
    }

    /// Whether `character`'s centre lies inside the box (in form space).
    pub(super) fn char_inside(&self, character: &TextChar) -> bool {
        if let Some(matrix) = character.matrix {
            return self.point_inside(character_center(character, matrix));
        }
        let mirrored = character
            .matrix
            .is_some_and(|matrix| matrix[0] * matrix[3] - matrix[1] * matrix[2] < 0.0);
        if !mirrored && character.rotation_degrees == 0.0 {
            return self.point_inside(Point {
                x: character.bbox.x + character.bbox.width * 0.5,
                y: character.bbox.y + character.bbox.height * 0.5,
            });
        }
        let theta = character.rotation_degrees.to_radians();
        let (sin, cos) = theta.sin_cos();
        let (ux, uy) = (cos, sin);
        let (vx, vy) = if mirrored { (sin, -cos) } else { (-sin, cos) };
        let along = character.bbox.width * 0.5;
        let across = character.bbox.height * 0.5;
        self.point_inside(Point {
            x: character.origin_x + along * ux + across * vx,
            y: character.origin_y + along * uy + across * vy,
        })
    }

    /// Cut `span` down to its glyphs inside the box. Returns no spans when none
    /// remain; returns the original span untouched when every glyph stays.
    #[cfg(test)]
    fn clip_span(&self, span: TextSpan) -> Vec<TextSpan> {
        self.clip_span_with_ranges(span)
            .into_iter()
            .map(|(span, _)| span)
            .collect()
    }

    fn clip_span_with_ranges(&self, span: TextSpan) -> Vec<(TextSpan, std::ops::Range<usize>)> {
        if span.text.is_empty() {
            return vec![(span, 0..0)];
        }
        if let Some(hull) = Self::hull(&span).filter(|_| Self::hull_is_trustworthy(&span)) {
            if self.rect_inside(&hull) {
                let count = span.text.chars().count();
                return vec![(span, 0..count)];
            }
            if self.rect_disjoint(&hull) {
                return Vec::new();
            }
        }
        let chars: Vec<(usize, char)> = span.text.char_indices().collect();
        let count = chars.len();
        if count == 0 {
            return vec![(span, 0..count)];
        }
        let layout = GlyphLayout::for_span(&span, count);
        let source_glyphs = span
            .glyph_widths()
            .filter(|glyphs| glyphs.len() == count)
            .map(<[f32]>::to_vec);
        let inside = layout.inside(&span, self);
        if inside.iter().all(|&kept| kept) {
            return vec![(span, 0..count)];
        }
        if !inside.iter().any(|&kept| kept) {
            return Vec::new();
        }
        let total_ink = span.ink_x_range();
        kept_runs(&inside)
            .into_iter()
            .enumerate()
            .map(|(piece_index, (first, last))| {
                let mut piece = match &layout {
                    GlyphLayout::Horizontal(glyphs) => {
                        build_horizontal_piece(&span, &chars, glyphs, total_ink, first, last)
                    }
                    GlyphLayout::Vertical(glyphs) => build_vertical_piece(&span, &chars, glyphs, first, last),
                };
                if let Some(source) = &source_glyphs {
                    let ink = piece.ink_x_range();
                    piece.set_ink_and_glyph_widths(ink, source[first..=last].to_vec());
                }
                piece.split_boundary_before = span.split_boundary_before || first > 0;
                piece.ligature_glyph = span.ligature_glyph && first == 0 && last + 1 == count;
                if piece_index > 0 {
                    piece.split_boundary_before = true;
                }
                (piece, first..last + 1)
            })
            .collect()
    }
}

struct HorizontalGlyphs {
    positions: Vec<f32>,
    /// Drawn extent of each glyph along the run, never negative. A trailing `TJ`
    /// pull-back folded into the last glyph's advance moves the pen but does not
    /// shrink the glyph itself. ~keep
    extents: Vec<f32>,
    uses_offsets: bool,
}

struct VerticalGlyphs {
    origin: Point,
    along: (f32, f32),
    across: (f32, f32),
    across_extent: f32,
    starts: Vec<f32>,
    advances: Vec<f32>,
}

enum GlyphLayout {
    Horizontal(HorizontalGlyphs),
    Vertical(VerticalGlyphs),
}

impl GlyphLayout {
    fn for_span(span: &TextSpan, count: usize) -> Self {
        if span.wmode != 0 {
            Self::Vertical(vertical_glyph_layout(span, count))
        } else {
            Self::Horizontal(horizontal_glyph_layout(span, count))
        }
    }

    fn inside(&self, span: &TextSpan, clip: &FormBBoxClip) -> Vec<bool> {
        match self {
            Self::Horizontal(glyphs) => glyphs
                .positions
                .iter()
                .zip(&glyphs.extents)
                .map(|(&char_x, &width)| clip.point_inside(horizontal_char_center(span, char_x, width)))
                .collect(),
            Self::Vertical(glyphs) => glyphs
                .starts
                .iter()
                .zip(&glyphs.advances)
                .map(|(&start, &advance)| clip.point_inside(vertical_char_center(glyphs, start, advance)))
                .collect(),
        }
    }
}

fn kept_runs(inside: &[bool]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut index = 0;
    while index < inside.len() {
        if !inside[index] {
            index += 1;
            continue;
        }
        let first = index;
        while index + 1 < inside.len() && inside[index + 1] {
            index += 1;
        }
        runs.push((first, index));
        index += 1;
    }
    runs
}

/// The horizontal-layout glyph positions and widths of `span`, matching
/// [`TextSpan::to_chars`]: accurate offsets when they fit the span, else
/// per-glyph widths, else an even split. Also reports whether the positions
/// came from `char_x_offsets`.
fn horizontal_glyph_layout(span: &TextSpan, count: usize) -> HorizontalGlyphs {
    const OFFSET_BBOX_TOLERANCE: f32 = 0.5;
    let offsets_fit = span.char_x_offsets.len() == count
        && span.char_x_offsets.iter().all(|&x| {
            x.is_finite()
                && x >= span.bbox.x - OFFSET_BBOX_TOLERANCE
                && x <= span.bbox.x + span.bbox.width + OFFSET_BBOX_TOLERANCE
        });
    if offsets_fit {
        let positions = span.char_x_offsets.clone();
        let has_widths = span.char_widths.len() == count;
        let widths: Vec<f32> = (0..count)
            .map(|i| {
                if has_widths {
                    span.char_widths[i]
                } else if i + 1 < count {
                    (positions[i + 1] - positions[i]).max(0.0)
                } else {
                    (span.bbox.x + span.bbox.width - positions[i]).max(0.0)
                }
            })
            .collect();
        let extents = clean_or_extent_widths(span, &positions, &widths);
        return HorizontalGlyphs {
            positions,
            extents,
            uses_offsets: true,
        };
    }
    if span.char_widths.len() == count {
        let mut positions = Vec::with_capacity(count);
        let mut x = span.bbox.x;
        for &width in &span.char_widths {
            positions.push(x);
            x += width;
        }
        let extents = clean_or_extent_widths(span, &positions, &span.char_widths);
        return HorizontalGlyphs {
            positions,
            extents,
            uses_offsets: false,
        };
    }
    let uniform = if count == 0 {
        0.0
    } else {
        span.bbox.width / count as f32
    };
    let positions = (0..count).map(|i| span.bbox.x + i as f32 * uniform).collect();
    let extent = if uniform.is_finite() { uniform.max(0.0) } else { 0.0 };
    HorizontalGlyphs {
        positions,
        extents: vec![extent; count],
        uses_offsets: false,
    }
}

fn clean_or_extent_widths(span: &TextSpan, positions: &[f32], widths: &[f32]) -> Vec<f32> {
    match span.glyph_widths() {
        Some(glyphs) if glyphs.len() == widths.len() && glyphs.iter().all(|width| width.is_finite()) => glyphs.to_vec(),
        _ => horizontal_extent_widths(span, positions, widths),
    }
}

/// Widths for judging and sizing each drawn glyph. A negative recorded advance
/// holds a `TJ` pull-back after the glyph, not the glyph's own width: recover the
/// last glyph's extent from the span's visible ink, else use a neighbouring glyph's
/// advance, so the clip never sees the pull-back as the glyph's middle or width. ~keep
fn horizontal_extent_widths(span: &TextSpan, positions: &[f32], widths: &[f32]) -> Vec<f32> {
    let count = widths.len();
    let ink_end = span.ink_x_range().map(|(_, end)| end);
    let fallback = |index: usize| {
        widths[..index]
            .iter()
            .rev()
            .chain(widths[index + 1..].iter())
            .find(|width| width.is_finite() && **width > 0.0)
            .copied()
            .unwrap_or(0.0)
    };
    (0..count)
        .map(|index| {
            let width = widths[index];
            if width.is_finite() && width >= 0.0 {
                return width;
            }
            let fallback = fallback(index);
            if index + 1 == count
                && let Some(end) = ink_end
            {
                let recovered = end - positions[index];
                let cap = fallback.max(span.font_size.max(0.0)).max(1.0) * 2.0;
                if recovered.is_finite() && recovered > 0.0 && recovered <= cap {
                    return recovered;
                }
            }
            fallback
        })
        .collect()
}

/// Vertical-writing glyph positions in page space. The span's box is the
/// axis-aligned page-space hull of the column, so recover the run origin from
/// the snapped rotation and step each glyph along its writing direction. ~keep
fn vertical_glyph_layout(span: &TextSpan, count: usize) -> VerticalGlyphs {
    let theta = span.rotation_degrees.to_radians();
    let (sin, cos) = theta.sin_cos();
    let along = (sin, -cos);
    let across = (cos, sin);
    let across_extent = if across.0.abs() >= across.1.abs() {
        span.bbox.width
    } else {
        span.bbox.height
    };
    let along_extent = if along.0.abs() >= along.1.abs() {
        span.bbox.width
    } else {
        span.bbox.height
    };
    let origin_x = if along.0.abs() >= across.0.abs() {
        if along.0 >= 0.0 {
            span.bbox.x
        } else {
            span.bbox.x + span.bbox.width
        }
    } else if across.0 >= 0.0 {
        span.bbox.x
    } else {
        span.bbox.x + span.bbox.width
    };
    let origin_y = if along.1.abs() >= across.1.abs() {
        if along.1 >= 0.0 {
            span.bbox.y
        } else {
            span.bbox.y + span.bbox.height
        }
    } else if across.1 >= 0.0 {
        span.bbox.y
    } else {
        span.bbox.y + span.bbox.height
    };
    let uniform = if count == 0 { 0.0 } else { along_extent / count as f32 };
    let has_widths = span.char_widths.len() == count;
    let clean = span.glyph_widths().filter(|widths| widths.len() == count);
    let mut pen = 0.0;
    let mut starts = Vec::with_capacity(count);
    let mut advances = Vec::with_capacity(count);
    for i in 0..count {
        let advance = clean
            .map(|widths| widths[i].abs())
            .or_else(|| (has_widths && span.char_widths[i].is_finite()).then(|| span.char_widths[i].abs()))
            .unwrap_or(uniform);
        starts.push(pen);
        advances.push(advance);
        pen += advance;
    }
    VerticalGlyphs {
        origin: Point {
            x: origin_x,
            y: origin_y,
        },
        along,
        across,
        across_extent,
        starts,
        advances,
    }
}

fn horizontal_char_center(span: &TextSpan, char_x: f32, width: f32) -> Point {
    let along = (char_x + width * 0.5) - span.bbox.x;
    let across = span.bbox.height * 0.5;
    let theta_deg = if span.mirrored {
        span.rotation_degrees - 2.0 * span.page_rotation_applied as f32
    } else {
        span.rotation_degrees
    };
    let (sin, cos) = theta_deg.to_radians().sin_cos();
    let (ux, uy) = (cos, sin);
    let (vx, vy) = if span.mirrored { (sin, -cos) } else { (-sin, cos) };
    Point {
        x: span.bbox.x + along * ux + across * vx,
        y: span.bbox.y + along * uy + across * vy,
    }
}

/// Centre of a drawn glyph from its page-space origin and text rendering matrix.
/// Horizontal runs advance along the matrix x axis and extend up its y axis;
/// a negative font size flips both axes, and a vertical run advances down the
/// matrix y axis from its origin with the glyph width across the x axis. ~keep
fn character_center(character: &TextChar, matrix: [f32; 6]) -> Point {
    let [a, b, c, d, _, _] = matrix;
    let origin = Point {
        x: character.origin_x,
        y: character.origin_y,
    };
    let width = character.advance_width.abs();
    let height = character.font_size.abs();
    let (along, across) = if character.font_size > 0.0 && character.rendered_advance < 0.0 {
        ((-c * height, -d * height), (a * width, b * width))
    } else {
        let flip = if character.font_size < 0.0 { -1.0 } else { 1.0 };
        (
            (a * width * flip, b * width * flip),
            (c * height * flip, d * height * flip),
        )
    };
    Point {
        x: origin.x + 0.5 * (along.0 + across.0),
        y: origin.y + 0.5 * (along.1 + across.1),
    }
}

fn vertical_char_center(glyphs: &VerticalGlyphs, start: f32, advance: f32) -> Point {
    let along = start + advance * 0.5;
    let across = glyphs.across_extent * 0.5;
    Point {
        x: glyphs.origin.x + glyphs.along.0 * along + glyphs.across.0 * across,
        y: glyphs.origin.y + glyphs.along.1 * along + glyphs.across.1 * across,
    }
}

fn build_horizontal_piece(
    span: &TextSpan,
    chars: &[(usize, char)],
    glyphs: &HorizontalGlyphs,
    total_ink: Option<(f32, f32)>,
    first: usize,
    last: usize,
) -> TextSpan {
    let mut piece = span.clone();
    set_piece_text(&mut piece, span, chars, first, last);
    let count = chars.len();
    let positions = &glyphs.positions;
    let (left, width) = if span.rtl_draw_logical && glyphs.uses_offsets && first != last {
        // Logical RTL order need not match physical glyph order.
        let (left, right) = (first..=last).fold((f32::INFINITY, f32::NEG_INFINITY), |(left, right), i| {
            (left.min(positions[i]), right.max(positions[i] + glyphs.extents[i]))
        });
        (left, (right - left).max(0.0))
    } else {
        (
            positions[first],
            ((positions[last] - positions[first]) + glyphs.extents[last]).max(0.0),
        )
    };
    let along_first = left - span.bbox.x;
    let theta_deg = if span.mirrored {
        span.rotation_degrees - 2.0 * span.page_rotation_applied as f32
    } else {
        span.rotation_degrees
    };
    let (sin, cos) = theta_deg.to_radians().sin_cos();
    let (ux, uy) = (cos, sin);
    piece.bbox.x = span.bbox.x + along_first * ux;
    piece.bbox.y = span.bbox.y + along_first * uy;
    piece.bbox.width = width;
    piece.char_widths = if span.char_widths.len() == count {
        let mut char_widths = span.char_widths[first..=last].to_vec();
        if let Some(last_width) = char_widths.last_mut() {
            *last_width = glyphs.extents[last];
        }
        char_widths
    } else {
        Vec::new()
    };
    piece.char_x_offsets = if glyphs.uses_offsets && span.char_x_offsets.len() == count {
        positions[first..=last]
            .iter()
            .map(|&position| piece.bbox.x + (position - left))
            .collect()
    } else {
        Vec::new()
    };
    if let Some((ink_start, ink_end)) = total_ink {
        let start = (ink_start - left).clamp(0.0, width);
        let end = (ink_end - left).clamp(0.0, width);
        if start < end {
            piece.set_ink_x_range(Some((piece.bbox.x + start, piece.bbox.x + end)));
        } else {
            piece.set_ink_x_range(None);
        }
    } else {
        piece.set_ink_x_range(None);
    }
    piece
}

fn build_vertical_piece(
    span: &TextSpan,
    chars: &[(usize, char)],
    glyphs: &VerticalGlyphs,
    first: usize,
    last: usize,
) -> TextSpan {
    let mut piece = span.clone();
    set_piece_text(&mut piece, span, chars, first, last);
    let count = chars.len();
    let start = glyphs.starts[first];
    let length: f32 = glyphs.advances[first..=last].iter().sum();
    let base = Point {
        x: glyphs.origin.x + glyphs.along.0 * start,
        y: glyphs.origin.y + glyphs.along.1 * start,
    };
    let end = Point {
        x: base.x + glyphs.along.0 * length,
        y: base.y + glyphs.along.1 * length,
    };
    let across = Point {
        x: glyphs.across.0 * glyphs.across_extent,
        y: glyphs.across.1 * glyphs.across_extent,
    };
    let corners = [
        base,
        end,
        Point {
            x: base.x + across.x,
            y: base.y + across.y,
        },
        Point {
            x: end.x + across.x,
            y: end.y + across.y,
        },
    ];
    let min_x = corners.iter().map(|point| point.x).fold(f32::INFINITY, f32::min);
    let max_x = corners.iter().map(|point| point.x).fold(f32::NEG_INFINITY, f32::max);
    let min_y = corners.iter().map(|point| point.y).fold(f32::INFINITY, f32::min);
    let max_y = corners.iter().map(|point| point.y).fold(f32::NEG_INFINITY, f32::max);
    piece.bbox = Rect::new(min_x, min_y, max_x - min_x, max_y - min_y);
    piece.char_widths = if span.char_widths.len() == count {
        span.char_widths[first..=last].to_vec()
    } else {
        Vec::new()
    };
    piece.char_x_offsets = if span.char_x_offsets.len() == count {
        span.char_x_offsets[first..=last].to_vec()
    } else {
        Vec::new()
    };
    piece.set_ink_x_range(None);
    piece
}

fn set_piece_text(piece: &mut TextSpan, span: &TextSpan, chars: &[(usize, char)], first: usize, last: usize) {
    let byte_start = chars[first].0;
    let byte_end = chars[last].0 + chars[last].1.len_utf8();
    piece.text = span.text[byte_start..byte_end].to_string();
    piece.style = span.style.as_ref().and_then(|style| style.slice(first, last + 1));
    let inferred = &span.inferred_space_offsets;
    let from = inferred.partition_point(|&offset| offset < byte_start);
    let to = inferred.partition_point(|&offset| offset < byte_end);
    piece.inferred_space_offsets = inferred[from..to].iter().map(|offset| offset - byte_start).collect();
}

impl<'doc> TextExtractor<'doc> {
    /// Replace the spans from `spans_before` on with their `/BBox`-clipped pieces,
    /// keeping hold groups and every sequence-keyed side table in step.
    pub(super) fn clip_form_spans_to_bbox(&mut self, spans_before: usize, clip: &FormBBoxClip) {
        let old_spans = self.spans.split_off(spans_before);
        let has_holds = !self.span_holds.is_empty();
        let old_holds = if has_holds {
            self.span_holds.split_off(spans_before)
        } else {
            Vec::new()
        };
        let mut kept_spans = Vec::with_capacity(old_spans.len());
        let mut kept_holds = Vec::with_capacity(old_holds.len());
        for (index, span) in old_spans.into_iter().enumerate() {
            let hold = old_holds.get(index).copied().unwrap_or(0);
            if !clip.span_needs_clip(&span) {
                kept_spans.push(span);
                if has_holds {
                    kept_holds.push(hold);
                }
                continue;
            }
            let old_sequence = span.sequence;
            let old_key = SpanKey::of(&span);
            let old_bbox = span.bbox;
            let reversed_scope = self.reversed_chars_sequences.remove(&old_sequence);
            let word_spaced = self.word_spaced_spans.remove(&old_sequence);
            let stretched = self.stretched_spans.remove(&old_sequence);
            let pen_continuation = self.pen_continuations.remove(&old_key);
            let ocr_layer = self.ocr_layer_spans.remove(&old_key);
            let nonpainting_form = self.nonpainting_form_spans.remove(&old_sequence);
            let was_invisible = self.invisible_spans.iter().any(|(seq, _)| *seq == old_sequence);
            if was_invisible {
                self.invisible_spans.retain(|(seq, _)| *seq != old_sequence);
            }
            let paint = self.placed_paint.span_paint(old_sequence);
            let pieces = clip.clip_span_with_ranges(span);
            for (piece_index, (mut piece, range)) in pieces.into_iter().enumerate() {
                if piece_index == 0 {
                    piece.sequence = old_sequence;
                } else {
                    piece.sequence = self.span_sequence_counter;
                    self.span_sequence_counter += 1;
                }
                if let Some(paint) = paint {
                    self.placed_paint.inherit_span_paint(piece.sequence, paint, range);
                }
                if let Some(scope) = reversed_scope {
                    self.reversed_chars_sequences.insert(piece.sequence, scope);
                }
                if word_spaced {
                    self.word_spaced_spans.insert(piece.sequence);
                }
                if let Some(stretch) = stretched {
                    self.stretched_spans.insert(piece.sequence, stretch);
                }
                if ocr_layer {
                    self.ocr_layer_spans.insert(SpanKey::of(&piece));
                }
                if nonpainting_form {
                    self.nonpainting_form_spans.insert(piece.sequence);
                }
                if was_invisible {
                    self.invisible_spans.push((piece.sequence, piece.bbox));
                }
                if pen_continuation
                    && piece_index == 0
                    && piece.bbox.x.to_bits() == old_bbox.x.to_bits()
                    && piece.bbox.y.to_bits() == old_bbox.y.to_bits()
                {
                    self.pen_continuations.insert(SpanKey::of(&piece));
                }
                kept_spans.push(piece);
                if has_holds {
                    kept_holds.push(hold);
                }
            }
        }
        self.spans.extend(kept_spans);
        if has_holds {
            self.span_holds.extend(kept_holds);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str, bbox: Rect, char_widths: Vec<f32>) -> TextSpan {
        TextSpan {
            provenance: None,
            text_rise: 0.0,
            artifact_type: None,
            text: text.to_string(),
            bbox,
            font_name: "F1".into(),
            font_size: 10.0,
            font_weight: FontWeight::Normal,
            color: Color::black(),
            mcid: None,
            mcid_scope: None,
            sequence: 0,
            split_boundary_before: false,
            offset_semantic: false,
            is_italic: false,
            is_monospace: false,
            char_spacing: 0.0,
            word_spacing: 0.0,
            horizontal_scaling: 100.0,
            primary_detected: false,
            char_widths,
            char_x_offsets: Vec::new(),
            heading_level: None,
            rotation_degrees: 0.0,
            wmode: 0,
            rtl_draw_logical: false,
            ligature_glyph: false,
            sheared: false,
            mirrored: false,
            page_rotation_applied: 0,
            ink_extent: None,
            style: None,
            inferred_space_offsets: Vec::new(),
        }
    }

    #[test]
    fn nonpainting_form_mark_follows_disjoint_fragments() {
        // The signed advances in the repeated Form fixture put the first and last glyphs inside
        // the BBox, with the two middle glyphs outside.
        let input = span("ABCD", Rect::new(20.0, 10.0, 36.0, 10.0), vec![6.0, 24.0, -24.0, 6.0]);
        let clip = FormBBoxClip::new([0.0, 0.0, 30.0, 40.0], &Matrix::identity()).unwrap();
        let mut extractor = TextExtractor::new();
        extractor.nonpainting_form_spans.insert(input.sequence);
        extractor.span_sequence_counter = input.sequence + 1;
        extractor.spans.push(input);

        extractor.clip_form_spans_to_bbox(0, &clip);

        let spans: Vec<_> = extractor
            .spans
            .iter()
            .map(|span| (span.text.as_str(), span.sequence))
            .collect();
        assert_eq!(spans, [("A", 0), ("D", 1)]);
        assert_eq!(extractor.nonpainting_form_spans, ahash::AHashSet::from_iter([0, 1]));

        let outside = FormBBoxClip::new([100.0, 0.0, 130.0, 40.0], &Matrix::identity()).unwrap();
        extractor.clip_form_spans_to_bbox(0, &outside);
        assert!(extractor.spans.is_empty());
        assert!(extractor.nonpainting_form_spans.is_empty());
    }

    #[test]
    fn clipped_reversed_run_keeps_scope_on_every_new_sequence() {
        let mut extractor = TextExtractor::new();
        let mut input = span("אבגד12", Rect::new(0.0, 0.0, 35.0, 10.0), vec![5.0; 6]);
        input.rtl_draw_logical = true;
        input.sequence = 4;
        // A clip retains two disjoint logical pieces in the source order.
        input.char_x_offsets = vec![18.0, 12.0, 6.0, 0.0, 24.0, 30.0];
        extractor.spans.push(input);
        extractor.span_sequence_counter = 10;
        extractor.reversed_chars_sequences.insert(4, 3);
        let clip = FormBBoxClip::new([10.0, -1.0, 32.0, 12.0], &Matrix::identity()).expect("clip");
        extractor.clip_form_spans_to_bbox(0, &clip);
        assert!(extractor.spans.len() >= 2, "{:?}", extractor.spans);
        for piece in &extractor.spans {
            assert_eq!(extractor.reversed_chars_sequences.get(&piece.sequence), Some(&3));
        }
    }

    #[test]
    fn clipped_logical_rtl_run_keeps_the_physical_hull_and_logical_offsets() {
        let mut input = span("אבגד", Rect::new(0.0, 0.0, 23.0, 10.0), vec![5.0; 4]);
        input.rtl_draw_logical = true;
        input.char_x_offsets = vec![18.0, 12.0, 6.0, 0.0];
        let clip = FormBBoxClip::new([6.0, 0.0, 24.0, 12.0], &Matrix::identity()).expect("clip");
        assert!(clip.span_needs_clip(&input));
        let pieces = clip.clip_span(input);
        assert_eq!(pieces.len(), 1);
        let piece = &pieces[0];
        assert_eq!(piece.text, "אבג");
        assert_eq!(piece.bbox.x, 6.0);
        assert_eq!(piece.bbox.width, 17.0);
        assert_eq!(piece.char_x_offsets, [18.0, 12.0, 6.0]);
        assert_eq!(piece.char_widths, [5.0; 3]);
    }

    #[test]
    fn rotated_run_cuts_along_its_writing_axis() {
        // Tm [0 1 -1 0 x y]: the run reads up the page, ten 6-point glyphs = 60 points tall.
        let mut input = span("abcdefghij", Rect::new(0.0, 0.0, 60.0, 10.0), vec![6.0; 10]);
        input.rotation_degrees = 90.0;
        let clip = FormBBoxClip::new([-10.0, 0.0, 0.0, 30.0], &Matrix::identity()).expect("clip");
        assert!(clip.span_needs_clip(&input));
        let pieces = clip.clip_span(input);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].text, "abcde");
        assert_eq!(pieces[0].char_widths, vec![6.0; 5]);
        assert!((pieces[0].bbox.width - 30.0).abs() < 1e-4);
        assert!((pieces[0].page_bbox().height - 30.0).abs() < 1e-4);
    }

    #[test]
    fn mirrored_run_cuts_on_the_reflected_axis() {
        // Horizontal mirror about the run origin: glyphs advance toward -x.
        let mut input = span("abcdefghij", Rect::new(0.0, 0.0, 60.0, 10.0), vec![6.0; 10]);
        input.rotation_degrees = 180.0;
        input.mirrored = true;
        let clip = FormBBoxClip::new([-30.0, 0.0, 0.0, 10.0], &Matrix::identity()).expect("clip");
        let pieces = clip.clip_span(input);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].text, "abcde");
        assert!((pieces[0].bbox.width - 30.0).abs() < 1e-4);
        let box_ = pieces[0].page_bbox();
        assert!((box_.x + 30.0).abs() < 1e-4 && box_.x + box_.width <= 1e-4);
    }

    #[test]
    fn vertical_run_cuts_from_the_kept_end_of_its_column() {
        let mut input = span("abcdefghij", Rect::new(10.0, 0.0, 12.0, 60.0), vec![-6.0; 10]);
        input.wmode = 1;
        let clip = FormBBoxClip::new([10.0, 0.0, 22.0, 30.0], &Matrix::identity()).expect("clip");
        let pieces = clip.clip_span(input);
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].text, "fghij");
        assert_eq!(pieces[0].char_widths, vec![-6.0; 5]);
        assert!((pieces[0].bbox.y - 0.0).abs() < 1e-4);
        assert!((pieces[0].bbox.height - 30.0).abs() < 1e-4);
    }

    fn pulled_back_run() -> TextSpan {
        let mut input = span("abcd", Rect::new(100.0, 50.0, 18.0, 10.0), vec![6.0, 6.0, 6.0, -194.0]);
        input.bbox.width = -176.0;
        input.set_ink_x_range(Some((100.0, 124.0)));
        input
    }

    #[test]
    fn trailing_pull_back_is_not_the_last_glyph_middle() {
        let clip = FormBBoxClip::new([0.0, 40.0, 110.0, 65.0], &Matrix::identity()).expect("clip");
        let pieces = clip.clip_span(pulled_back_run());
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].text, "ab");
        assert_eq!(pieces[0].char_widths, vec![6.0, 6.0]);
        assert!((pieces[0].bbox.width - 12.0).abs() < 1e-4);
    }

    #[test]
    fn trailing_pull_back_keeps_the_last_glyph_inside_the_box_with_its_own_width() {
        let clip = FormBBoxClip::new([118.0, 40.0, 200.0, 65.0], &Matrix::identity()).expect("clip");
        let pieces = clip.clip_span(pulled_back_run());
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].text, "d");
        assert_eq!(pieces[0].char_widths, vec![6.0]);
        assert!((pieces[0].bbox.width - 6.0).abs() < 1e-4);
    }

    #[test]
    fn a_box_holding_the_whole_pulled_back_line_keeps_every_glyph() {
        let clip = FormBBoxClip::new([90.0, 40.0, 200.0, 65.0], &Matrix::identity()).expect("clip");
        let pieces = clip.clip_span(pulled_back_run());
        assert_eq!(pieces.len(), 1);
        assert_eq!(pieces[0].text, "abcd");
    }

    fn turned_vertical_run(rotation: f32, bbox: Rect) -> TextSpan {
        let mut input = span("ABCDEF", bbox, vec![-10.0; 6]);
        input.wmode = 1;
        input.rotation_degrees = rotation;
        input
    }

    #[test]
    fn a_vertical_run_in_a_turned_form_clips_along_its_page_direction() {
        for (rotation, bbox, cut_box) in [
            (0.0, Rect::new(200.0, 340.0, 10.0, 60.0), [190.0, 360.0, 220.0, 405.0]),
            (90.0, Rect::new(300.0, 200.0, 60.0, 10.0), [290.0, 190.0, 340.0, 220.0]),
            (180.0, Rect::new(390.0, 400.0, 10.0, 60.0), [380.0, 400.0, 400.0, 440.0]),
            (-90.0, Rect::new(140.0, 390.0, 60.0, 10.0), [160.0, 380.0, 210.0, 410.0]),
        ] {
            let clip = FormBBoxClip::new(cut_box, &Matrix::identity()).expect("clip");
            let pieces = clip.clip_span(turned_vertical_run(rotation, bbox));
            assert_eq!(pieces.len(), 1, "rotation {rotation}");
            assert_eq!(pieces[0].text, "ABCD", "rotation {rotation}");
            let mut whole = cut_box;
            whole[0] = bbox.x - 5.0;
            whole[1] = bbox.y - 5.0;
            whole[2] = bbox.x + bbox.width + 5.0;
            whole[3] = bbox.y + bbox.height + 5.0;
            let clip = FormBBoxClip::new(whole, &Matrix::identity()).expect("clip");
            let pieces = clip.clip_span(turned_vertical_run(rotation, bbox));
            assert_eq!(pieces.len(), 1, "whole rotation {rotation}");
            assert_eq!(pieces[0].text, "ABCDEF", "whole rotation {rotation}");
        }
    }
}
