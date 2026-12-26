//! Text columns of a PaddleOCR page, so that line grouping does not join two columns that share a
//! baseline.
//!
//! A column gutter is claimed only between prose: several wide boxes on each side, standing side by
//! side, making up most of that side. A table with a narrow label or number column keeps its rows.

/// A box as `[left, top, right, bottom]`.
pub(super) type BoxBounds = [f64; 4];

/// Narrowest box, in median box heights, that reads as a line of prose rather than a table cell.
const PROSE_MIN_WIDTH_IN_LINE_HEIGHTS: f64 = 10.0;
/// Narrowest gutter, in median box heights.
const GUTTER_MIN_WIDTH_IN_LINE_HEIGHTS: f64 = 0.5;
/// Fewest prose boxes wholly on each side of a gutter.
const GUTTER_MIN_PROSE_BOXES_PER_SIDE: usize = 5;
/// Fewest prose boxes left of a gutter that have one right of it on the same baseline.
const GUTTER_MIN_SHARED_BASELINES: usize = 3;
/// One prose box in this many may cross a gutter: a running title or a wide heading.
const GUTTER_PROSE_PER_CROSSING: usize = 10;

/// The x positions of the column gutters, left to right. Empty for a page without columns.
pub(super) fn column_cuts(boxes: &[BoxBounds]) -> Vec<f64> {
    let mut heights: Vec<f64> = boxes.iter().map(|b| b[3] - b[1]).filter(|&h| h > 0.0).collect();
    heights.sort_by(f64::total_cmp);
    let Some(&height) = heights.get(heights.len() / 2) else {
        return Vec::new();
    };
    let is_prose = |b: &BoxBounds| b[2] - b[0] >= PROSE_MIN_WIDTH_IN_LINE_HEIGHTS * height;
    let prose: Vec<&BoxBounds> = boxes.iter().filter(|b| is_prose(b)).collect();
    if prose.len() < 2 * GUTTER_MIN_PROSE_BOXES_PER_SIDE {
        return Vec::new();
    }

    let mut edges: Vec<(f64, i32)> = prose.iter().flat_map(|b| [(b[0], 1), (b[2], -1)]).collect();
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let allowed = (prose.len() / GUTTER_PROSE_PER_CROSSING).max(1) as i32;
    let mut runs: Vec<(f64, f64)> = Vec::new();
    let mut coverage = 0;
    for pair in edges.windows(2) {
        let (left, right) = (pair[0].0, pair[1].0);
        coverage += pair[0].1;
        if left >= right || coverage > allowed {
            continue;
        }
        match runs.last_mut() {
            Some(run) if run.1 >= left => run.1 = right,
            _ => runs.push((left, right)),
        }
    }

    runs.into_iter()
        .filter(|&(start, end)| end - start >= GUTTER_MIN_WIDTH_IN_LINE_HEIGHTS * height)
        .map(|(start, end)| (start + end) / 2.0)
        .filter(|&cut| {
            let left: Vec<&&BoxBounds> = prose.iter().filter(|b| b[2] <= cut).collect();
            let right: Vec<&&BoxBounds> = prose.iter().filter(|b| b[0] >= cut).collect();
            let shared = left
                .iter()
                .filter(|a| right.iter().any(|b| a[1] < b[3] && b[1] < a[3]))
                .count();
            left.len() >= GUTTER_MIN_PROSE_BOXES_PER_SIDE
                && right.len() >= GUTTER_MIN_PROSE_BOXES_PER_SIDE
                && 2 * left.len() >= boxes.iter().filter(|b| b[2] <= cut).count()
                && 2 * right.len() >= boxes.iter().filter(|b| b[0] >= cut).count()
                && shared >= GUTTER_MIN_SHARED_BASELINES
        })
        .collect()
}

/// The column holding the whole of `bounds`, or `None` for a box that crosses a gutter.
pub(super) fn column_of(bounds: &BoxBounds, cuts: &[f64]) -> Option<usize> {
    let lane = cuts.partition_point(|&cut| cut <= bounds[0]);
    (lane == cuts.partition_point(|&cut| cut < bounds[2])).then_some(lane)
}

/// Reorder line groups so that each column is read to its end before the next one. A line that
/// crosses a gutter closes the columns above it.
pub(super) fn read_columns_in_turn(groups: Vec<Vec<usize>>, boxes: &[BoxBounds], cuts: &[f64]) -> Vec<Vec<usize>> {
    if cuts.is_empty() {
        return groups;
    }
    let top = |group: &[usize]| group.iter().map(|&i| boxes[i][1]).fold(f64::INFINITY, f64::min);
    let mut groups = groups;
    groups.sort_by(|a, b| top(a).total_cmp(&top(b)));

    let mut ordered = Vec::with_capacity(groups.len());
    let mut columns: Vec<Vec<Vec<usize>>> = vec![Vec::new(); cuts.len() + 1];
    for group in groups {
        match group.first().and_then(|&i| column_of(&boxes[i], cuts)) {
            Some(column) => columns[column].push(group),
            None => {
                ordered.extend(columns.iter_mut().flat_map(std::mem::take));
                ordered.push(group);
            }
        }
    }
    ordered.extend(columns.into_iter().flatten());
    ordered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn two_column_rows(right_width: f64) -> Vec<BoxBounds> {
        (0..6)
            .flat_map(|row| {
                let top = f64::from(row) * 30.0;
                [
                    [50.0, top, 450.0, top + 20.0],
                    [500.0, top, 500.0 + right_width, top + 20.0],
                ]
            })
            .collect()
    }

    #[test]
    fn prose_columns_have_a_gutter_between_them() {
        assert_eq!(column_cuts(&two_column_rows(400.0)), vec![475.0]);
    }

    #[test]
    fn a_narrow_number_column_is_not_a_text_column() {
        assert_eq!(column_cuts(&two_column_rows(60.0)), Vec::<f64>::new());
    }

    #[test]
    fn a_box_crossing_the_gutter_belongs_to_no_column() {
        assert_eq!(column_of(&[50.0, 0.0, 900.0, 20.0], &[475.0]), None);
        assert_eq!(column_of(&[50.0, 0.0, 450.0, 20.0], &[475.0]), Some(0));
        assert_eq!(column_of(&[500.0, 0.0, 900.0, 20.0], &[475.0]), Some(1));
    }
}
