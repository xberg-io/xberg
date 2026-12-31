//! Keep independent ruled grids apart when a strictly inset cell grid is close
//! enough to snap onto its parent. ~keep

use super::{SNAP_TOL, SharedLineGeometry, TableDetectionConfig, UnionFind, detect_intersections, is_valid_table};
use crate::elements::{LineCap, PathContent, PathOperation};
use crate::layout::TextSpan;
use crate::structure::table_extractor::Table;

const MAX_NESTED_RULES: usize = 96;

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

    fn crosses(self, other: Self) -> bool {
        if self.horizontal == other.horizontal {
            return false;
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
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for &index in &paths {
            let rule = rules[index];
            if rule.horizontal {
                ys.push(rule.coordinate);
            } else {
                xs.push(rule.coordinate);
            }
        }
        xs.sort_by(f32::total_cmp);
        ys.sort_by(f32::total_cmp);
        let full = |axis: &[f32]| axis.len() >= 3 && axis.windows(2).all(|pair| pair[1] - pair[0] > SNAP_TOL);
        if !full(&xs) || !full(&ys) {
            return None;
        }
        // Every rule must run all the way across its own grid. Open rules, merged-cell
        // layouts, and disconnected fragments stay with the ordinary detector. ~keep
        let half_width = paths.iter().map(|&index| rules[index].half_width).fold(0.0, f32::max);
        paths
            .iter()
            .all(|&index| {
                let rule = rules[index];
                let across = if rule.horizontal { &xs } else { &ys };
                rule.start == across[0] && rule.end == across[across.len() - 1]
            })
            .then_some(Self {
                paths,
                xs,
                ys,
                half_width,
            })
    }

    fn nearly_touches_parent_cell(&self, parent: &Self) -> bool {
        let clearance = |inner: &[f32], outer: &[f32]| {
            let &end = inner.last()?;
            outer.windows(2).find_map(|window| {
                let (before, after) = (inner[0] - window[0], window[1] - end);
                (before > 0.0 && after > 0.0).then_some(before.min(after))
            })
        };
        clearance(&self.xs, &parent.xs)
            .zip(clearance(&self.ys, &parent.ys))
            .is_some_and(|(x, y)| {
                let separation = x.min(y);
                separation <= SNAP_TOL && separation > self.half_width + parent.half_width
            })
    }
}

fn partition(paths: &[PathContent]) -> Option<[Grid; 2]> {
    if !(12..=MAX_NESTED_RULES).contains(&paths.len()) {
        return None;
    }
    let rules: Vec<_> = paths.iter().map(Rule::from_path).collect::<Option<_>>()?;
    let mut groups = UnionFind::new(rules.len());
    for (index, &rule) in rules.iter().enumerate() {
        for (other, &candidate) in rules[..index].iter().enumerate() {
            if rule.crosses(candidate) {
                groups.union(index, other);
            }
        }
    }
    let mut components = groups.groups().into_values();
    let first = Grid::new(components.next()?, &rules)?;
    let second = Grid::new(components.next()?, &rules)?;
    if components.next().is_some() {
        return None;
    }
    if second.nearly_touches_parent_cell(&first) {
        Some([first, second])
    } else if first.nearly_touches_parent_cell(&second) {
        Some([second, first])
    } else {
        None
    }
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
            let [parent, inset] = partition(&paths).expect("one proven inset grid");
            assert_eq!(parent.paths.len(), 10);
            assert_eq!(inset.paths.len(), 11);
        }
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
