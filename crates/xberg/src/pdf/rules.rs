//! Drawn ruling-line detection from a PDF page's vector paths.
//!
//! Shared by the adaptive layout pre-screen ([`super::layout_gate`], which is
//! only compiled with the `layout-detection` feature) and the borderless
//! heuristic table gate in [`super::native::table`], which is compiled whenever
//! `pdf` is. It lives here rather than in `layout_gate` so the heuristic gate's
//! behaviour does not silently change with the `layout-detection` feature — a
//! table admitted in one build and rejected in another would be worse than
//! either answer on its own (xberg-io/xberg#1399).

/// Horizontal tolerance when clustering span edges into table column anchors,
/// and the maximum thickness of a line still considered a rule.
pub(crate) const GRID_EDGE_ALIGN_TOLERANCE_PTS: f32 = 3.0;

/// Straight lines shorter than this are decoration, not rules, in points.
pub(crate) const RULED_LINE_MIN_LENGTH_PTS: f32 = 20.0;

/// Thin horizontal paths of any shape, at least [`RULED_LINE_MIN_LENGTH_PTS`]
/// long and at most [`GRID_EDGE_ALIGN_TOLERANCE_PTS`] high, for the adaptive
/// layout pre-screen. Unlike [`rule_orientation`] it keeps compound and curved
/// paths, since tables are also ruled with hairline shapes no producer draws as
/// one segment or bar.
#[cfg_attr(not(feature = "layout-detection"), allow(dead_code))] // ~keep: only the adaptive layout pre-screen counts page-wide
pub(crate) fn count_thin_horizontal_paths<'a>(
    paths: impl IntoIterator<Item = &'a xberg_native_pdf::elements::PathContent>,
) -> usize {
    paths
        .into_iter()
        .filter(|path| {
            path.bbox.width.abs() >= RULED_LINE_MIN_LENGTH_PTS
                && path.bbox.height.abs() <= GRID_EDGE_ALIGN_TOLERANCE_PTS
        })
        .count()
}

/// Vertical centre, in PDF user space, of a horizontal rule that spans the
/// full width `[x0, x1]`.
///
/// A producer draws a table's top and bottom rule just outside the text it
/// frames, so a caller that only looks *between* a region's words sees no rule
/// at all on a table ruled only at its edges. Exposing the rule's own
/// coordinate lets that caller compare it with a pitch-extended band instead.
pub(crate) fn horizontal_rule_center_y(
    path: &xberg_native_pdf::elements::PathContent,
    x0: f32,
    x1: f32,
) -> Option<f32> {
    if rule_orientation(path) != Some(RuleOrientation::Horizontal) {
        return None;
    }
    let rule_x0 = path.bbox.x;
    let rule_x1 = path.bbox.x + path.bbox.width;
    let spans = rule_x0 <= x0 + GRID_EDGE_ALIGN_TOLERANCE_PTS && rule_x1 >= x1 - GRID_EDGE_ALIGN_TOLERANCE_PTS;
    spans.then_some(path.bbox.y + path.bbox.height * 0.5)
}

/// Left edge, right edge and vertical centre, in PDF user space, of a horizontal rule of
/// any width.
pub(crate) fn horizontal_rule_extent(path: &xberg_native_pdf::elements::PathContent) -> Option<(f32, f32, f32)> {
    (rule_orientation(path) == Some(RuleOrientation::Horizontal)).then_some((
        path.bbox.x,
        path.bbox.x + path.bbox.width,
        path.bbox.y + path.bbox.height * 0.5,
    ))
}

/// The vertical rules a path draws, each as `(x, bottom, top)` in PDF user space: the path itself
/// when it is one rule, else every straight vertical line segment of a thin stroked path. A form
/// generator strokes several box edges as one path of `m`/`l` pairs, which the per-path rule
/// helpers see as one shape that is no rule. A rectangle (`re`) is left out: a
/// chart's plot frame is drawn as one. ~keep
pub(crate) fn vertical_rule_segments(path: &xberg_native_pdf::elements::PathContent) -> Vec<(f32, f32, f32)> {
    use xberg_native_pdf::elements::PathOperation;
    if rule_orientation(path) == Some(RuleOrientation::Vertical) {
        return vec![(
            path.bbox.x + path.bbox.width * 0.5,
            path.bbox.y,
            path.bbox.y + path.bbox.height,
        )];
    }
    if !path.has_stroke() || path.matrix.is_some() || path.stroke_width > GRID_EDGE_ALIGN_TOLERANCE_PTS {
        return Vec::new();
    }
    let mut segments = Vec::new();
    let mut current: Option<(f32, f32)> = None;
    for operation in &path.operations {
        match *operation {
            PathOperation::MoveTo(x, y) => current = Some((x, y)),
            PathOperation::LineTo(x, y) => {
                if let Some((from_x, from_y)) = current
                    && [from_x, from_y, x, y].iter().all(|value| value.is_finite())
                    && (from_x - x).abs() <= GRID_EDGE_ALIGN_TOLERANCE_PTS
                    && (from_y - y).abs() >= RULED_LINE_MIN_LENGTH_PTS
                {
                    segments.push(((from_x + x) * 0.5, from_y.min(y), from_y.max(y)));
                }
                current = Some((x, y));
            }
            PathOperation::CurveTo(.., x, y) => current = Some((x, y)),
            PathOperation::Rectangle(..) | PathOperation::ClosePath => current = None,
        }
    }
    segments
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RuleOrientation {
    Horizontal,
    Vertical,
}

fn rule_orientation(path: &xberg_native_pdf::elements::PathContent) -> Option<RuleOrientation> {
    let width = path.bbox.width.abs();
    let height = path.bbox.height.abs();
    let is_rule_shape = path.is_straight_line() || painted_rule_bar(path);
    if !is_rule_shape {
        return None;
    }
    if width >= RULED_LINE_MIN_LENGTH_PTS && height <= GRID_EDGE_ALIGN_TOLERANCE_PTS {
        Some(RuleOrientation::Horizontal)
    } else if height >= RULED_LINE_MIN_LENGTH_PTS && width <= GRID_EDGE_ALIGN_TOLERANCE_PTS {
        Some(RuleOrientation::Vertical)
    } else {
        None
    }
}

/// A filled, unstroked rectangle: the bar a producer paints in place of a
/// stroked rule. Requires the rectangle op or a four-corner closed path so a
/// text-shaped or glyph-shaped fill cannot be mistaken for one. ~keep
pub(crate) fn painted_rule_bar(path: &xberg_native_pdf::elements::PathContent) -> bool {
    use xberg_native_pdf::elements::PathOperation;
    if !path.has_fill() || path.has_stroke() {
        return false;
    }
    matches!(
        path.operations.as_slice(),
        [PathOperation::Rectangle(..)]
            | [
                PathOperation::MoveTo(..),
                PathOperation::LineTo(..),
                PathOperation::LineTo(..),
                PathOperation::LineTo(..),
            ]
            | [
                PathOperation::MoveTo(..),
                PathOperation::LineTo(..),
                PathOperation::LineTo(..),
                PathOperation::LineTo(..),
                PathOperation::ClosePath,
            ]
    )
}
#[cfg(test)]
mod tests {
    // Rule counting for the borderless-table admission gate.

    use super::{RuleOrientation, rule_orientation};
    use xberg_native_pdf::elements::PathContent;
    use xberg_native_pdf::elements::PathOperation;
    use xberg_native_pdf::layout::Color;

    const RULE_WIDTH: f32 = 400.0;

    fn stroked_line(y: f32) -> PathContent {
        PathContent::from_operations(vec![
            PathOperation::MoveTo(60.0, y),
            PathOperation::LineTo(60.0 + RULE_WIDTH, y),
        ])
    }

    fn painted_bar(y: f32) -> PathContent {
        PathContent::from_operations(vec![PathOperation::Rectangle(60.0, y, RULE_WIDTH, 1.0)])
            .with_fill(Color::black())
            .with_stroke_width(0.0)
    }

    #[test]
    fn counts_a_stroked_segment_as_a_horizontal_rule() {
        assert_eq!(
            rule_orientation(&stroked_line(300.0)),
            Some(RuleOrientation::Horizontal)
        );
    }

    #[test]
    fn counts_a_filled_unstroked_bar_as_a_horizontal_rule() {
        // How SERFF and other print-era form generators draw table rules
        // (xberg-io/xberg#3352).
        assert_eq!(rule_orientation(&painted_bar(300.0)), Some(RuleOrientation::Horizontal));
    }

    #[test]
    fn splits_a_stroked_path_of_box_edges_into_its_vertical_rules() {
        // ntrs-20040081236 p50 strokes two edges of its column divider as one path.
        let divider = PathContent::from_operations(vec![
            PathOperation::MoveTo(406.38, 770.64),
            PathOperation::LineTo(406.38, 741.48),
            PathOperation::MoveTo(406.38, 686.28),
            PathOperation::LineTo(406.38, 444.96),
            PathOperation::MoveTo(48.24, 589.38),
            PathOperation::LineTo(565.68, 589.38),
            PathOperation::MoveTo(200.0, 400.0),
            PathOperation::LineTo(200.0, 390.0),
        ]);

        assert_eq!(rule_orientation(&divider), None);
        assert_eq!(
            super::vertical_rule_segments(&divider),
            vec![(406.38, 741.48, 770.64), (406.38, 444.96, 686.28)]
        );
    }

    #[test]
    fn a_rectangle_or_an_unstroked_outline_draws_no_vertical_rule() {
        let frame = PathContent::from_operations(vec![PathOperation::Rectangle(60.0, 100.0, 300.0, 200.0)]);
        let outline = PathContent::from_operations(vec![
            PathOperation::MoveTo(60.0, 100.0),
            PathOperation::LineTo(60.0, 300.0),
            PathOperation::LineTo(90.0, 300.0),
        ])
        .with_fill(Color::black())
        .with_stroke_width(0.0);

        assert!(super::vertical_rule_segments(&frame).is_empty());
        assert!(super::vertical_rule_segments(&outline).is_empty());
    }

    #[test]
    fn a_text_shaped_fill_is_not_a_rule() {
        // Glyph outlines are filled paths too; only a rectangle or a closed
        // four-corner polygon counts.
        let glyph = PathContent::from_operations(vec![
            PathOperation::MoveTo(60.0, 300.0),
            PathOperation::LineTo(70.0, 300.0),
            PathOperation::CurveTo(72.0, 302.0, 72.0, 306.0, 70.0, 308.0),
            PathOperation::LineTo(60.0, 308.0),
        ])
        .with_fill(Color::black())
        .with_stroke_width(0.0);

        assert_eq!(rule_orientation(&glyph), None);
    }

    #[test]
    fn thin_horizontal_paths_count_any_hairline_shape() {
        // A curved hairline is no rule to `rule_orientation`, but still rules a table.
        let curved_hairline = PathContent::from_operations(vec![
            PathOperation::MoveTo(60.0, 300.0),
            PathOperation::CurveTo(160.0, 301.0, 260.0, 301.0, 360.0, 300.0),
        ]);
        let shortest = PathContent::from_operations(vec![PathOperation::Rectangle(60.0, 300.0, 20.0, 3.0)]);
        let short = PathContent::from_operations(vec![PathOperation::Rectangle(60.0, 300.0, 19.0, 1.0)]);
        let cell = PathContent::from_operations(vec![PathOperation::Rectangle(60.0, 300.0, RULE_WIDTH, 3.5)]);
        let vertical = PathContent::from_operations(vec![PathOperation::Rectangle(60.0, 300.0, 1.0, RULE_WIDTH)]);
        let paths = [
            stroked_line(300.0),
            painted_bar(280.0),
            curved_hairline,
            shortest,
            short,
            cell,
            vertical,
        ];
        assert_eq!(rule_orientation(&paths[2]), None);
        assert_eq!(super::count_thin_horizontal_paths(&paths), 4);
    }

    #[test]
    fn a_filled_cell_is_not_a_rule() {
        // A shaded header or highlighted cell is a filled rectangle as well; its
        // height exceeds the rule tolerance.
        let cell = PathContent::from_operations(vec![PathOperation::Rectangle(60.0, 300.0, RULE_WIDTH, 26.0)])
            .with_fill(Color::black())
            .with_stroke_width(0.0);
        assert_eq!(rule_orientation(&cell), None);
    }
}
