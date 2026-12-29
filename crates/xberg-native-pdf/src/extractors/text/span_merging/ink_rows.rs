//! The drawn glyph-run boxes of a page, indexed for the gap questions of the merge fold.

use super::Rect;
use ahash::AHashMap;

/// Vertical size of one [`InkRows`] bucket, in points: about half a body line, so a gap query
/// reads only the few buckets its band overlaps.
const INK_ROW_BUCKET_PT: f32 = 4.0;

/// Gap a glyph run must at least partly fill before it counts, in points.
const MIN_INK_GAP_PT: f32 = 0.5;

/// Fraction of the gap the ink must cover.
const MIN_INK_GAP_COVERAGE: f32 = 0.35;

/// A script is clearly shorter than the runs it sits between.
const MAX_SCRIPT_HEIGHT_RATIO: f32 = 0.9;

/// Buckets one [`InkRows`] box or query band may span. A taller box (a `1e9 Tf` run) goes to the
/// linear list, and a taller band asks every bucket once, so neither loops over a saturated bucket
/// range.
const MAX_INK_ROW_BUCKETS: u64 = 64;

/// The boxes of one bucket in left-edge order. `reach[i]` is the farthest right edge among the
/// first `i + 1` boxes, so a query walking leftwards stops once nothing before it reaches the gap.
#[derive(Default)]
struct InkRow {
    boxes: Vec<Rect>,
    reach: Vec<f32>,
}

impl InkRow {
    fn index(&mut self) {
        self.boxes.sort_by(|a, b| a.x.total_cmp(&b.x));
        let mut farthest = f32::NEG_INFINITY;
        self.reach = self
            .boxes
            .iter()
            .map(|ink| {
                farthest = farthest.max(ink.x + ink.width);
                farthest
            })
            .collect();
    }

    /// The boxes that can overlap the horizontal range `from..to`.
    fn near(&self, from: f32, to: f32) -> impl Iterator<Item = &Rect> {
        let end = self.boxes.partition_point(|ink| ink.x < to);
        self.boxes[..end]
            .iter()
            .zip(&self.reach[..end])
            .rev()
            .take_while(move |&(_, &reach)| reach > from)
            .map(|(ink, _)| {
                #[cfg(test)]
                READ_BOXES.with(|total| total.set(total.get() + 1));
                ink
            })
    }
}

/// Drawn glyph-run boxes bucketed by vertical position and sorted by left edge, so the merge fold
/// can ask what sits in a gap without scanning every run on the page for every pair.
pub(super) struct InkRows {
    rows: AHashMap<i64, InkRow>,
    /// Boxes too tall to bucket, or without finite edges.
    unindexed: Vec<Rect>,
}

impl InkRows {
    pub(super) fn new(boxes: &[Rect]) -> Self {
        let mut rows: AHashMap<i64, InkRow> = AHashMap::new();
        let mut unindexed = Vec::new();
        for ink in boxes {
            let range = Self::bucket_range(ink.y, ink.y + ink.height)
                .filter(|(first, last)| last.abs_diff(*first) < MAX_INK_ROW_BUCKETS);
            match range {
                Some((first, last)) if ink.x.is_finite() && ink.width.is_finite() => {
                    for bucket in first..=last {
                        rows.entry(bucket).or_default().boxes.push(*ink);
                    }
                }
                _ => unindexed.push(*ink),
            }
        }
        rows.values_mut().for_each(InkRow::index);
        Self { rows, unindexed }
    }

    fn bucket_range(bottom: f32, top: f32) -> Option<(i64, i64)> {
        if !bottom.is_finite() || !top.is_finite() {
            return None;
        }
        let (low, high) = (bottom.min(top), bottom.max(top));
        Some((
            (low / INK_ROW_BUCKET_PT).floor() as i64,
            (high / INK_ROW_BUCKET_PT).floor() as i64,
        ))
    }

    /// True when a box that covers a good part of the horizontal gap between `left` and `right`
    /// also satisfies `counts`, which is given the bottom and top of the two runs' vertical band.
    fn any_in_gap(&self, left: &Rect, right: &Rect, counts: impl Fn(&Rect, f32, f32) -> bool) -> bool {
        let gap_start = left.x + left.width;
        let gap_end = right.x;
        let gap_width = gap_end - gap_start;
        if gap_width.is_nan() || gap_width <= MIN_INK_GAP_PT {
            return false;
        }
        let band_bottom = left.y.min(right.y);
        let band_top = (left.y + left.height).max(right.y + right.height);
        let matches = |ink: &Rect| {
            let overlap = (ink.x + ink.width).min(gap_end) - ink.x.max(gap_start);
            overlap > gap_width * MIN_INK_GAP_COVERAGE && counts(ink, band_bottom, band_top)
        };
        if self.unindexed.iter().any(matches) {
            return true;
        }
        let in_row = |row: &InkRow| row.near(gap_start, gap_end).any(matches);
        match Self::bucket_range(band_bottom, band_top) {
            Some((first, last)) if last.abs_diff(first) < MAX_INK_ROW_BUCKETS => {
                (first..=last).filter_map(|bucket| self.rows.get(&bucket)).any(in_row)
            }
            _ => self.rows.values().any(in_row),
        }
    }

    /// True when a glyph run shorter than `left` and `right`, centred inside their vertical
    /// band, covers a good part of the gap between them: a script drawn between two base-line
    /// runs. A run on a neighbouring line can clip the band under tight leading, but its centre
    /// lies outside it.
    pub(super) fn has_script_in_gap(&self, left: &Rect, right: &Rect) -> bool {
        let max_script_height = left.height.max(right.height) * MAX_SCRIPT_HEIGHT_RATIO;
        self.any_in_gap(left, right, |ink, band_bottom, band_top| {
            let centre = ink.y + ink.height * 0.5;
            ink.height < max_script_height && centre > band_bottom && centre < band_top
        })
    }

    /// True when a glyph run of any height covers a good part of the gap between `left` and
    /// `right` and is centred in their vertical band, as a subscript drawn between a variable and
    /// the next symbol (`λᵢr…`) does. A descender or ascender from a neighbouring line can clip
    /// the band under tight leading, but its centre lies outside it; an edge that only clips the
    /// gap and stays under the coverage fraction is ignored as well.
    pub(super) fn has_glyph_in_gap(&self, left: &Rect, right: &Rect) -> bool {
        self.any_in_gap(left, right, |ink, band_bottom, band_top| {
            let centre = ink.y + ink.height * 0.5;
            centre > band_bottom && centre < band_top
        })
    }
}

#[cfg(test)]
thread_local! {
    /// Bucketed boxes the gap queries have looked at.
    static READ_BOXES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_report_a_glyph_in_the_gap_but_not_an_edge_that_clips_it() {
        // `left` ends at x=10, `right` starts at x=24: a 14-unit gap on the
        // baseline band [0, 10]. ~keep
        let left = Rect::new(0.0, 0.0, 10.0, 10.0);
        let right = Rect::new(24.0, 0.0, 10.0, 10.0);
        // 8 of the 14 units, shifted down but overlapping the band. ~keep
        let subscript = Rect::new(13.0, -3.0, 8.0, 8.0);
        assert!(InkRows::new(&[left, right, subscript]).has_glyph_in_gap(&left, &right));
        // 2 of the 14 units, under the coverage fraction. ~keep
        let descender_edge = Rect::new(9.0, -4.0, 3.0, 6.0);
        assert!(!InkRows::new(&[left, right, descender_edge]).has_glyph_in_gap(&left, &right));
        // A neighbouring line's descender clips the band, but its centre is above it. ~keep
        let neighbour = Rect::new(13.0, 9.5, 8.0, 5.0);
        assert!(!InkRows::new(&[left, right, neighbour]).has_glyph_in_gap(&left, &right));
    }

    #[test]
    fn should_find_a_wide_box_that_starts_far_before_the_gap() {
        let left = Rect::new(500.0, 0.0, 10.0, 10.0);
        let right = Rect::new(524.0, 0.0, 10.0, 10.0);
        let mut boxes: Vec<Rect> = (0..40).map(|i| Rect::new(10.0 * i as f32, 0.0, 5.0, 10.0)).collect();
        boxes.push(Rect::new(1.0, 2.0, 1000.0, 5.0));
        boxes.extend([left, right]);
        let rows = InkRows::new(&boxes);
        assert!(rows.has_glyph_in_gap(&left, &right));
        assert!(rows.has_script_in_gap(&left, &right));
    }

    #[test]
    fn should_read_few_boxes_for_each_gap_of_a_long_line() {
        const RUNS: usize = 5000;
        let line: Vec<Rect> = (0..RUNS)
            .map(|i| Rect::new(10.0 * i as f32, 700.0, 8.0, 10.0))
            .collect();
        let rows = InkRows::new(&line);
        READ_BOXES.with(|total| total.set(0));
        // The runs on either side of one run: the gap holds that run and nothing else. ~keep
        for run in line.windows(3) {
            assert!(rows.has_glyph_in_gap(&run[0], &run[2]));
            assert!(!rows.has_script_in_gap(&run[0], &run[2]));
        }
        let read = READ_BOXES.with(std::cell::Cell::get);
        // The 10 pt boxes on a baseline at 700 lie in three buckets. ~keep
        assert!((RUNS..=6 * RUNS).contains(&read), "{read} boxes read for {RUNS} runs");
    }
}
