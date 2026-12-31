//! Keep independent ruled grids apart when a strictly inset cell grid is close
//! enough to snap onto its parent. ~keep

use super::{SNAP_TOL, SharedLineGeometry, TableDetectionConfig, UnionFind, detect_intersections, is_valid_table};
use crate::elements::{LineCap, PathContent, PathOperation};
use crate::layout::TextSpan;
use crate::structure::table_extractor::Table;

const MAX_NESTED_RULES: usize = 96;
const MAX_NESTED_GRIDS: usize = 4;

#[derive(Clone, Copy)]
struct Rule {
    horizontal: bool,
    coordinate: f32,
    start: f32,
    end: f32,
    half_width: f32,
}

impl Rule {
    fn from_path(path: &PathContent) -> Option<Self> {
        if path.stroke_color.is_none()
            || path.stroke_width < 0.0
            || path.has_fill()
            || path.dash_pattern.is_some()
            || path.line_cap != LineCap::Butt
        {
            return None;
        }
        let [PathOperation::MoveTo(x0, y0), PathOperation::LineTo(x1, y1)] = path.operations.as_slice() else {
            return None;
        };
        let bounds = path.bbox;
        let (left, right) = (x0.min(*x1), x0.max(*x1));
        let (bottom, top) = (y0.min(*y1), y0.max(*y1));
        if (bounds.x, bounds.y, bounds.width, bounds.height) != (left, bottom, right - left, top - bottom) {
            return None;
        }
        let (horizontal, coordinate, start, end) = if y0 == y1 && bounds.width > SNAP_TOL {
            (true, bottom, left, right)
        } else if x0 == x1 && bounds.height > SNAP_TOL {
            (false, left, bottom, top)
        } else {
            return None;
        };
        let half_width = path.stroke_width * 0.5;
        [coordinate, start, end, half_width]
            .into_iter()
            .all(f32::is_finite)
            .then_some(Self {
                horizontal,
                coordinate,
                start,
                end,
                half_width,
            })
    }

    fn meets(self, other: Self) -> bool {
        if self.horizontal == other.horizontal {
            return self.coordinate == other.coordinate && (self.start == other.end || self.end == other.start);
        }
        let (h, v) = if self.horizontal { (self, other) } else { (other, self) };
        (h.start..=h.end).contains(&v.coordinate) && (v.start..=v.end).contains(&h.coordinate)
    }
}

struct Grid {
    paths: Vec<usize>,
    xs: Vec<f32>,
    ys: Vec<f32>,
    half_width: f32,
}

impl Grid {
    fn new(paths: Vec<usize>, rules: &[Rule]) -> Option<Self> {
        let (horizontal, vertical): (Vec<_>, Vec<_>) = paths
            .iter()
            .map(|&index| rules[index])
            .partition(|rule| rule.horizontal);
        let (ys, x_range) = complete_axis(horizontal)?;
        let (xs, y_range) = complete_axis(vertical)?;
        if x_range != [xs[0], *xs.last()?] || y_range != [ys[0], *ys.last()?] {
            return None;
        }
        let half_width = paths.iter().map(|&index| rules[index].half_width).fold(0.0, f32::max);
        Some(Self {
            paths,
            xs,
            ys,
            half_width,
        })
    }

    fn clearance_in_parent_cell(&self, parent: &Self) -> Option<f32> {
        let clearance = |inner: &[f32], outer: &[f32]| {
            let &end = inner.last()?;
            outer.windows(2).find_map(|window| {
                let (before, after) = (inner[0] - window[0], window[1] - end);
                (before > 0.0 && after > 0.0).then_some(before.min(after))
            })
        };
        let x = clearance(&self.xs, &parent.xs)?;
        let y = clearance(&self.ys, &parent.ys)?;
        let separation = x.min(y);
        (separation > self.half_width + parent.half_width).then_some(separation)
    }

    fn is_separate_from(&self, other: &Self) -> bool {
        let gap = |a: &[f32], b: &[f32]| (a[0] - b[b.len() - 1]).max(b[0] - a[a.len() - 1]);
        let clearance = SNAP_TOL.max(self.half_width + other.half_width);
        gap(&self.xs, &other.xs) > clearance || gap(&self.ys, &other.ys) > clearance
    }
}

// Certify the full axis before the general detector can snap or bridge gaps.
fn complete_axis(mut rules: Vec<Rule>) -> Option<(Vec<f32>, [f32; 2])> {
    rules.sort_unstable_by(|a, b| {
        if a.coordinate == b.coordinate {
            a.start.total_cmp(&b.start)
        } else {
            a.coordinate.total_cmp(&b.coordinate)
        }
    });
    let groups = rules.chunk_by(|a, b| a.coordinate == b.coordinate);
    let mut coordinates = Vec::new();
    let mut across = None;
    for pieces in groups {
        let first = pieces.first()?;
        let last = pieces.last()?;
        let extent = [first.start, last.end];
        if extent != *across.get_or_insert(extent)
            || pieces.windows(2).any(|pair| pair[0].end != pair[1].start)
            || coordinates
                .last()
                .is_some_and(|&prev| first.coordinate - prev <= SNAP_TOL)
        {
            return None;
        }
        coordinates.push(first.coordinate);
    }
    (coordinates.len() >= 3).then_some((coordinates, across?))
}

fn partition(paths: &[PathContent]) -> Option<Vec<Grid>> {
    if !(12..=MAX_NESTED_RULES).contains(&paths.len()) {
        return None;
    }
    let rules: Vec<_> = paths.iter().map(Rule::from_path).collect::<Option<_>>()?;
    let mut groups = UnionFind::new(rules.len());
    for (index, &rule) in rules.iter().enumerate() {
        for (other, &candidate) in rules[..index].iter().enumerate() {
            if rule.meets(candidate) {
                groups.union(index, other);
            }
        }
    }
    let components = groups.groups();
    if !(2..=MAX_NESTED_GRIDS).contains(&components.len()) {
        return None;
    }
    let mut grids: Vec<_> = components
        .into_values()
        .map(|paths| Grid::new(paths, &rules))
        .collect::<Option<_>>()?;
    let mut has_close_inset = false;
    for (index, grid) in grids.iter().enumerate() {
        for other in &grids[..index] {
            if let Some(clearance) = grid
                .clearance_in_parent_cell(other)
                .or_else(|| other.clearance_in_parent_cell(grid))
            {
                has_close_inset |= clearance <= SNAP_TOL;
            } else if !grid.is_separate_from(other) {
                return None;
            }
        }
    }
    grids.sort_unstable_by(|a, b| {
        b.ys[b.ys.len() - 1]
            .total_cmp(&a.ys[a.ys.len() - 1])
            .then_with(|| a.xs[0].total_cmp(&b.xs[0]))
    });
    has_close_inset.then_some(grids)
}

pub(super) fn detect(spans: &[TextSpan], paths: &[PathContent], config: &TableDetectionConfig) -> Option<Vec<Table>> {
    let grids = partition(paths)?;
    let mut tables = Vec::new();
    for grid in grids {
        if grid.xs.len() - 1 < config.min_table_columns {
            continue;
        }
        let paths: Vec<_> = grid.paths.into_iter().map(|index| paths[index].clone()).collect();
        // Keep all spans available to each grid. The outer cell owns its text including
        // the inset words, and the inset still records its own distinct cells. ~keep
        let mut detected = detect_intersections(spans, &paths, config, &SharedLineGeometry::default(), None);
        if detected.len() != 1 || !is_valid_table(&detected[0]) {
            return None;
        }
        tables.append(&mut detected);
    }
    (!tables.is_empty()).then_some(tables)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(xs: &[f32], ys: &[f32]) -> impl Iterator<Item = PathContent> {
        let (left, right) = (xs[0], xs[xs.len() - 1]);
        let (bottom, top) = (ys[0], ys[ys.len() - 1]);
        ys.iter()
            .map(move |&y| PathContent::line(left, y, right, y))
            .chain(xs.iter().map(move |&x| PathContent::line(x, bottom, x, top)))
    }

    #[test]
    fn keeps_a_close_inset_grid_distinct_from_the_cell_that_contains_it() {
        let outer = grid(
            &[60.0, 160.0, 540.0],
            &[500.0, 528.0, 570.0, 698.0, 712.0, 726.0, 740.0],
        );
        let inner = grid(
            &[161.6, 211.6, 261.6, 311.6],
            &[571.6, 585.6, 599.6, 613.6, 627.6, 641.6, 655.6],
        );
        let mut paths: Vec<_> = outer.chain(inner).collect();
        for reverse in [false, true] {
            if reverse {
                paths.reverse();
            }
            let grids = partition(&paths).expect("one proven inset grid");
            let [parent, inset] = grids.as_slice() else {
                panic!("expected exactly two grids");
            };
            assert_eq!(parent.paths.len(), 10);
            assert_eq!(inset.paths.len(), 11);
        }
    }

    #[test]
    fn keeps_grids_with_exact_endpoint_joined_rules_and_rejects_gaps() {
        let xs = [60.0, 160.0, 540.0];
        let ys = [500.0, 570.0, 698.0, 740.0];
        let splits = [60.0, 110.0, 125.0, 160.0, 540.0];
        let horizontal = ys
            .iter()
            .flat_map(|&y| splits.windows(2).map(move |x| PathContent::line(x[0], y, x[1], y)));
        let vertical = xs
            .iter()
            .flat_map(|&x| ys.windows(2).map(move |y| PathContent::line(x, y[0], x, y[1])));
        let inner = grid(&[161.6, 211.6, 261.6], &[571.6, 585.6, 599.6, 613.6]);
        let mut paths: Vec<_> = horizontal.chain(vertical).chain(inner).collect();
        let grids = partition(&paths).expect("exactly joined parts cover each rule");
        assert_eq!(grids.len(), 2);
        assert_eq!(grids[0].xs, xs);
        assert_eq!(grids[0].ys, ys);

        // A gap smaller than the normal snap tolerance still fails the partition proof.
        paths[1] = PathContent::line(110.5, ys[0], 125.0, ys[0]);
        assert!(partition(&paths).is_none());
    }

    #[test]
    fn keeps_an_independent_complete_grid_beside_a_close_nested_pair() {
        let outer = || grid(&[60.0, 160.0, 540.0], &[500.0, 570.0, 698.0, 740.0]);
        let inner = || grid(&[161.6, 211.6, 261.6], &[571.6, 585.6, 599.6, 613.6]);
        let other_xs = [60.0, 160.0, 260.0];
        let independent = grid(&other_xs, &[400.0, 414.0, 428.0]);
        let mut paths: Vec<_> = independent.chain(inner()).chain(outer()).collect();
        paths.reverse();
        let grids = partition(&paths).expect("a proven inset pair and a separate grid");
        assert_eq!(grids.len(), 3);
        assert_eq!(grids[2].xs, other_xs);
        assert_eq!(grids[2].ys, [400.0, 414.0, 428.0]);

        let nearby = grid(&other_xs, &[470.0, 484.0, 498.0]);
        let paths: Vec<_> = outer().chain(inner()).chain(nearby).collect();
        assert!(partition(&paths).is_none());

        let mut paths: Vec<_> = outer().chain(inner()).collect();
        for top in [400.0, 340.0] {
            paths.extend(grid(&other_xs, &[top - 28.0, top - 14.0, top]));
        }
        assert_eq!(partition(&paths).expect("four complete grids").len(), 4);
        paths.extend(grid(&other_xs, &[252.0, 266.0, 280.0]));
        assert!(partition(&paths).is_none());
    }

    #[test]
    fn leaves_open_or_overlapping_strokes_to_the_ordinary_detector() {
        let outer = || grid(&[60.0, 160.0, 540.0], &[500.0, 570.0, 698.0, 740.0]);
        let inner = || grid(&[161.6, 211.6, 261.6], &[571.6, 585.6, 599.6, 613.6]);
        let mut open: Vec<_> = outer().chain(inner()).collect();
        open[7] = PathContent::line(162.6, 571.6, 261.6, 571.6);
        assert!(partition(&open).is_none());
        let overlap: Vec<_> = outer()
            .chain(inner())
            .map(|mut path| {
                path.stroke_width = 2.0;
                path
            })
            .collect();
        assert!(partition(&overlap).is_none());

        let mut hairlines: Vec<_> = outer().chain(inner()).collect();
        for path in &mut hairlines {
            path.stroke_width = 0.0;
        }
        assert!(partition(&hairlines).is_some());
        hairlines[0].stroke_width = -0.5;
        assert!(partition(&hairlines).is_none());
    }

    #[test]
    fn leaves_far_touching_or_adjacent_grids_to_the_ordinary_detector() {
        let outer = || grid(&[60.0, 160.0, 540.0], &[500.0, 570.0, 698.0, 740.0]);
        for (xs, ys) in [
            ([166.0, 216.0, 266.0], [576.0, 590.0, 604.0]),
            ([160.0, 210.0, 260.0], [571.6, 585.6, 599.6]),
            ([541.6, 591.6, 641.6], [571.6, 585.6, 599.6]),
        ] {
            let paths: Vec<_> = outer().chain(grid(&xs, &ys)).collect();
            assert!(partition(&paths).is_none());
        }
    }
}
