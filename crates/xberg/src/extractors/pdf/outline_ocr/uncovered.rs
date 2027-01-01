//! The text-like ink that a page paints and its text layer does not: text that only OCR can read.
//!
//! The page is rendered without its native glyphs, so what is left is pictures and vector paths.
//! Marks of glyph size that stand in rows are text, whatever made them: a scan of any encoding, a
//! picture of text, or outlined letters in any form, rotation or colour.

use std::collections::BTreeSet;

use xberg_native_pdf::PdfDocument;

/// Resolution of the check render. A 5 pt glyph is about 5 pixels high here.
const DPI: u32 = 100;
/// A pixel this many levels away from the mean of its own cell is ink.
const INK_STEP: i32 = 40;
/// Side of the cell, in points, whose mean stands for the paper around a pixel.
const CELL_PT: f32 = 36.0;
/// Height range of a mark, in points.
const MARK_HEIGHT_PT: (f32, f32) = (3.0, 24.0);
/// A wider mark is a rule or a bar, not a glyph or a few touching glyphs.
const MAX_MARK_WIDTH_IN_HEIGHTS: f32 = 6.0;
/// A fuller mark is a block, not a glyph.
const MAX_MARK_FILL: f32 = 0.85;
/// A row of this many marks is a row of text.
const MIN_MARKS_PER_TEXT_ROW: usize = 6;
/// A row of this many marks adds to the weight of the text that other rows prove.
const MIN_MARKS_PER_SHORT_ROW: usize = 3;
const MIN_SHORT_CELL_COLUMNS: usize = 3;
const MIN_SHORT_CELL_ROWS: usize = 4;
const MIXED_SHORT_CELL_COLUMNS: usize = 4;
const MIN_FULL_SHORT_CELL_ROWS: usize = 3;
const MAX_SHORT_CELLS: usize = 256;
/// Allow the spacing of ruled cells while keeping widely separated bands from forming a single grid.
const MAX_SHORT_CELL_ROW_PITCH_IN_HEIGHTS: usize = 6;

/// A mark whose ink spreads this little across its long axis, relative to along it, is one straight
/// stroke.
const MAX_STROKE_SPREAD: f64 = 0.02;

/// The marks of a page that stand in rows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Uncovered {
    /// Rows of at least `MIN_MARKS_PER_TEXT_ROW` marks.
    pub(super) text_rows: usize,
    /// Marks in all rows of at least `MIN_MARKS_PER_SHORT_ROW` marks.
    pub(super) marks: usize,
    /// Marks belonging to repeated, aligned rows of short cells in the raster.
    pub(super) short_cell_marks: usize,
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct Mark {
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
}

impl Mark {
    fn height(&self) -> f32 {
        (self.y1 - self.y0 + 1) as f32
    }

    fn center_y(&self) -> usize {
        self.y0.midpoint(self.y1)
    }

    fn expires_at(self) -> u32 {
        // Nonnegative float bits preserve the original comparison at large raster coordinates.
        (self.x1 as f32 + 4.0 * self.height()).to_bits()
    }
}

/// The last mark of an open row and the number of marks in the row.
#[cfg_attr(test, derive(Debug, PartialEq, Eq))]
struct Row {
    last: Mark,
    bounds: Mark,
    count: usize,
}

/// The pixel sums of one mark, relative to its first pixel.
#[derive(Default)]
struct Moments {
    count: usize,
    x: f64,
    y: f64,
    xx: f64,
    yy: f64,
    xy: f64,
}

impl Moments {
    fn add(&mut self, x: f64, y: f64) {
        self.count += 1;
        self.x += x;
        self.y += y;
        self.xx += x * x;
        self.yy += y * y;
        self.xy += x * y;
    }

    /// Whether the pixels lie along one line: the minor axis of their spread is nothing beside the major.
    fn is_straight(&self) -> bool {
        let n = self.count as f64;
        let (xx, yy) = (self.xx / n - (self.x / n).powi(2), self.yy / n - (self.y / n).powi(2));
        let xy = self.xy / n - (self.x / n) * (self.y / n);
        let spread = (((xx - yy) / 2.0).powi(2) + xy * xy).sqrt();
        let (major, minor) = ((xx + yy) / 2.0 + spread, (xx + yy) / 2.0 - spread);
        minor <= MAX_STROKE_SPREAD * major
    }
}

fn px(points: f32) -> f32 {
    points * DPI as f32 / 72.0
}

/// The dark and light uncovered marks of page `index`, in that order. Includes marks from pictures
/// when requested. `None` when the page does not render within the memory and work limits.
pub(super) fn measure(doc: &PdfDocument, index: usize, max_bytes: usize, pictures: bool) -> Option<[Uncovered; 2]> {
    let render = if pictures {
        xberg_native_pdf::rendering::render_page_without_glyphs
    } else {
        xberg_native_pdf::rendering::render_page_without_glyphs_and_images
    };
    let (width, height, luminance) = render(doc, index, DPI, max_bytes).ok()?;
    let (width, height) = (width as usize, height as usize);
    (width > 0 && luminance.len() == width * height).then(|| measure_raster(&luminance, width, pictures, |_, _| true))
}

/// Count only short-cell ink present in the selected image and still contributing contrast to
/// the final page. The compositor requires exactly one placement of the selected object.
pub(super) fn visible_short_cell_image_marks(
    doc: &PdfDocument,
    index: usize,
    max_bytes: usize,
    image: xberg_native_pdf::object::ObjectRef,
) -> Option<usize> {
    let render = |budget, selection| {
        xberg_native_pdf::rendering::render_image_paint_luminance(doc, index, DPI, budget, image, selection).ok()
    };
    let (width, height, with_image) = render(max_bytes, None)?;
    let max_bytes = max_bytes.checked_sub(with_image.capacity())?;
    let (without_width, without_height, without_image) = render(max_bytes, Some(false))?;
    let (columns, rows) = (width as usize, height as usize);
    let len = columns.checked_mul(rows)?;
    if len == 0
        || (without_width, without_height) != (width, height)
        || [with_image.len(), without_image.len()] != [len; 2]
    {
        return None;
    }
    if with_image == without_image {
        return Some(0);
    }
    let max_bytes = max_bytes.checked_sub(without_image.capacity())?;
    let (source_width, source_height, source) = render(max_bytes, Some(true))?;
    if (source_width, source_height) != (width, height) || source.len() != len {
        return None;
    }
    let (cell, means) = cell_means(&source, columns, rows);
    let cell_columns = columns.div_ceil(cell);
    let owned_ink = |at: usize, light| {
        let source_delta = i32::from(source[at]) - means[(at / columns / cell) * cell_columns + at % columns / cell];
        let paint_delta = i32::from(with_image[at]) - i32::from(without_image[at]);
        if light {
            source_delta >= INK_STEP
                && (paint_delta >= INK_STEP
                    || image_supplies_light_contrast(at, columns, &source, &with_image, &without_image))
        } else {
            source_delta <= -INK_STEP && paint_delta <= -INK_STEP
        }
    };
    Some(max_short_cell_marks(measure_raster(
        &with_image,
        columns,
        true,
        owned_ink,
    )))
}

/// A light glyph can match unpainted paper. Require the image to darken an
/// adjoining source-backed surround and increase the final contrast across
/// the same pair of pixels.
fn image_supplies_light_contrast(
    at: usize,
    width: usize,
    source: &[u8],
    with_image: &[u8],
    without_image: &[u8],
) -> bool {
    const NEAR_INK_PX: usize = 2;
    let (x, y) = (at % width, at / width);
    let height = source.len() / width;
    for ny in y.saturating_sub(NEAR_INK_PX)..=(y + NEAR_INK_PX).min(height - 1) {
        for nx in x.saturating_sub(NEAR_INK_PX)..=(x + NEAR_INK_PX).min(width - 1) {
            let neighbor = ny * width + nx;
            let source_contrast = i32::from(source[at]) - i32::from(source[neighbor]);
            let darkest_with = i32::from(with_image[neighbor]);
            let darkest_without = i32::from(without_image[neighbor]);
            let with_contrast = i32::from(with_image[at]) - darkest_with;
            let without_contrast = i32::from(without_image[at]) - darkest_without;
            if source_contrast >= INK_STEP
                && darkest_without - darkest_with >= INK_STEP
                && with_contrast >= INK_STEP
                && with_contrast - without_contrast >= INK_STEP
            {
                return true;
            }
        }
    }
    false
}

pub(super) fn max_short_cell_marks([dark, light]: [Uncovered; 2]) -> usize {
    dark.short_cell_marks.max(light.short_cell_marks)
}

/// Keep the row and mark evidence from each pass together for the admission decision.
fn measure_raster(
    luminance: &[u8],
    width: usize,
    pictures: bool,
    accept_ink: impl Fn(usize, bool) -> bool,
) -> [Uncovered; 2] {
    let height = luminance.len() / width;
    let (cell, means) = cell_means(luminance, width, height);
    let columns = width.div_ceil(cell);
    let mut mask = vec![false; luminance.len()];
    let pass = |mask: &mut Vec<bool>, light: bool| {
        for (at, (ink, &level)) in mask.iter_mut().zip(luminance).enumerate() {
            let (x, y) = (at % width, at / width);
            let delta = i32::from(level) - means[(y / cell) * columns + x / cell];
            *ink = (if light { delta >= INK_STEP } else { delta <= -INK_STEP }) && accept_ink(at, light);
        }
        rows_of(glyph_sized_marks(mask, width), pictures)
    };
    [pass(&mut mask, false), pass(&mut mask, true)]
}

/// The mean of each cell, so that ink on a tinted panel or a scan of grey paper counts.
fn cell_means(luminance: &[u8], width: usize, height: usize) -> (usize, Vec<i32>) {
    let cell = px(CELL_PT) as usize;
    let columns = width.div_ceil(cell);
    let mut sums = vec![(0u64, 0u64); columns * height.div_ceil(cell)];
    for (at, &level) in luminance.iter().enumerate() {
        let sum = &mut sums[(at / width / cell) * columns + at % width / cell];
        sum.0 += u64::from(level);
        sum.1 += 1;
    }
    let means = sums.iter().map(|sum| (sum.0 / sum.1.max(1)) as i32).collect();
    (cell, means)
}

/// The connected marks of glyph size. Clears the mask.
fn glyph_sized_marks(mask: &mut [bool], width: usize) -> Vec<Mark> {
    let mut found = Vec::new();
    let mut stack = Vec::new();
    for start in 0..mask.len() {
        if !mask[start] {
            continue;
        }
        let (mark, ink) = take_mark(mask, width, start, &mut stack);
        let (w, h) = ((mark.x1 - mark.x0 + 1) as f32, mark.height());
        let sized = h >= px(MARK_HEIGHT_PT.0) && h <= px(MARK_HEIGHT_PT.1) && w <= MAX_MARK_WIDTH_IN_HEIGHTS * h;
        // The four pixels admit a small mark that fills its box. ~keep
        // A slanted straight stroke is hatching or a drawing, not a glyph. The slant of italic type is
        // far steeper than half a width per height. ~keep
        let hatch = w >= 0.5 * h && ink.is_straight();
        if sized && !hatch && ink.count as f32 <= MAX_MARK_FILL * w * h + 4.0 {
            found.push(mark);
        }
    }
    found
}

/// The bounds and pixel moments of the 8-connected ink around `start`.
fn take_mark(mask: &mut [bool], width: usize, start: usize, stack: &mut Vec<usize>) -> (Mark, Moments) {
    let height = mask.len() / width;
    let (x, y) = (start % width, start / width);
    let mut mark = Mark {
        x0: x,
        y0: y,
        x1: x,
        y1: y,
    };
    let mut ink = Moments::default();
    mask[start] = false;
    stack.push(start);
    while let Some(at) = stack.pop() {
        let (x, y) = (at % width, at / width);
        // The start is the first pixel in raster order, so a pixel can lie left of it. ~keep
        ink.add(x as f64 - (start % width) as f64, (y - start / width) as f64);
        mark.x0 = mark.x0.min(x);
        mark.x1 = mark.x1.max(x);
        mark.y0 = mark.y0.min(y);
        mark.y1 = mark.y1.max(y);
        for ny in y.saturating_sub(1)..=(y + 1).min(height - 1) {
            for nx in x.saturating_sub(1)..=(x + 1).min(width - 1) {
                let next = ny * width + nx;
                if mask[next] {
                    mask[next] = false;
                    stack.push(next);
                }
            }
        }
    }
    (mark, ink)
}

#[derive(Default)]
struct OpenRows {
    by_expiry: BTreeSet<(u32, usize)>,
    by_y: BTreeSet<(usize, usize)>,
}

impl OpenRows {
    fn insert(&mut self, index: usize, last: Mark) {
        self.by_expiry.insert((last.expires_at(), index));
        self.by_y.insert((last.y0, index));
    }

    fn remove(&mut self, index: usize, last: Mark) {
        self.by_expiry.remove(&(last.expires_at(), index));
        self.by_y.remove(&(last.y0, index));
    }

    fn expire_before(&mut self, x: usize, rows: &[Row]) {
        let start = (x as f32).to_bits();
        while let Some(&(_, index)) = self.by_expiry.first().filter(|(end, _)| *end < start) {
            self.remove(index, rows[index].last);
        }
    }

    fn candidates(&self, mark: Mark, max_vertical_span: usize) -> impl Iterator<Item = usize> + '_ {
        // A taller open mark is impossible, so earlier starts cannot overlap.
        let first_y = mark.y0.saturating_sub(max_vertical_span);
        self.by_y
            .range((first_y, 0)..=(mark.y1, usize::MAX))
            .map(|&(_, index)| index)
    }
}

/// Chain the marks left to right. The marks of a row overlap vertically, have like heights and
/// have gaps of at most one and a half heights.
fn chain_marks(mut marks: Vec<Mark>, #[cfg(test)] checked: &mut usize) -> Vec<Row> {
    marks.sort_unstable_by_key(|mark| (mark.x0, mark.y0));
    let max_vertical_span = marks.iter().map(|mark| mark.y1 - mark.y0).max().unwrap_or_default();
    let mut rows: Vec<Row> = Vec::new();
    let mut open = OpenRows::default();
    for mark in marks {
        open.expire_before(mark.x0, &rows);
        let nearest = open
            .candidates(mark, max_vertical_span)
            .filter_map(|index| {
                #[cfg(test)]
                {
                    *checked += 1;
                }
                joining_gap(&rows[index].last, &mark).map(|gap| (gap, index))
            })
            // Equal gaps still favor the row opened first, regardless of its height.
            .min();
        if let Some((_, index)) = nearest {
            let row = &mut rows[index];
            open.remove(index, row.last);
            let right = row.last.x1.max(mark.x1);
            row.bounds.x1 = right;
            row.bounds.y0 = row.bounds.y0.min(mark.y0);
            row.bounds.y1 = row.bounds.y1.max(mark.y1);
            row.last = Mark { x1: right, ..mark };
            row.count += 1;
            open.insert(index, row.last);
        } else {
            open.insert(rows.len(), mark);
            rows.push(Row {
                last: mark,
                bounds: mark,
                count: 1,
            });
        }
    }
    rows
}

fn rows_of(marks: Vec<Mark>, pictures: bool) -> Uncovered {
    #[cfg(test)]
    let reference = row_matching_tests::reference_when_measuring(&marks);
    #[cfg(test)]
    let mut checked = 0;
    let rows = chain_marks(
        marks,
        #[cfg(test)]
        &mut checked,
    );
    #[cfg(test)]
    if let Some((expected, exhaustive)) = reference {
        row_matching_tests::record_page_comparison(&rows, &expected, checked, exhaustive);
    }
    Uncovered {
        text_rows: rows.iter().filter(|row| row.count >= MIN_MARKS_PER_TEXT_ROW).count(),
        marks: rows
            .iter()
            .map(|row| row.count)
            .filter(|&count| count >= MIN_MARKS_PER_SHORT_ROW)
            .sum(),
        short_cell_marks: if pictures { short_cell_marks(&rows) } else { 0 },
    }
}

/// Separate short groups can be text where the same columns repeat on several baselines.
fn short_cell_marks(rows: &[Row]) -> usize {
    let mut cells: Vec<_> = rows
        .iter()
        .filter(|row| (MIN_MARKS_PER_SHORT_ROW..MIN_MARKS_PER_TEXT_ROW).contains(&row.count))
        .take(MAX_SHORT_CELLS + 1)
        .collect();
    if !(MIN_SHORT_CELL_ROWS * MIN_SHORT_CELL_COLUMNS..=MAX_SHORT_CELLS).contains(&cells.len()) {
        return 0;
    }
    cells.sort_unstable_by_key(|cell| cell.bounds.center_y());
    let mut remaining = cells.as_mut_slice();
    let mut anchor: &[&Row] = &[];
    let mut mixed = MixedShortCellRun::default();
    let mut previous: Option<(usize, usize)> = None;
    let (mut row_count, mut marks, mut best) = (0, 0, 0);
    while let Some(first) = remaining.first() {
        let start = first.bounds.center_y();
        let height = first.bounds.height() as usize;
        let end = remaining.partition_point(|cell| cell.bounds.center_y() - start <= height / 2);
        let (band, tail) = remaining.split_at_mut(end);
        remaining = tail;
        band.sort_unstable_by_key(|cell| cell.bounds.x0);
        if band.len() < MIN_SHORT_CELL_COLUMNS || band.windows(2).any(|pair| pair[0].bounds.x1 >= pair[1].bounds.x0) {
            anchor = &[];
            mixed = MixedShortCellRun::default();
            previous = None;
            row_count = 0;
            marks = 0;
            continue;
        }
        let near_previous = previous.is_some_and(|(y, other_height)| {
            start - y <= MAX_SHORT_CELL_ROW_PITCH_IN_HEIGHTS.saturating_mul(height.min(other_height))
        });
        if !near_previous || !same_short_cell_columns(anchor, band) {
            anchor = band;
            row_count = 0;
            marks = 0;
        }
        let band_marks = band.iter().map(|cell| cell.count).sum::<usize>();
        row_count += 1;
        marks += band_marks;
        previous = Some((start, height));
        if row_count >= MIN_SHORT_CELL_ROWS {
            best = best.max(marks);
        }
        best = best.max(mixed.observe(band, band_marks, near_previous));
    }
    best
}

#[derive(Default)]
struct MixedShortCellRun<'a> {
    anchor: &'a [&'a Row],
    rows: usize,
    full_rows: usize,
    marks: usize,
}

impl<'a> MixedShortCellRun<'a> {
    fn observe(&mut self, band: &'a [&'a Row], band_marks: usize, near_previous: bool) -> usize {
        let full = band.len() == MIXED_SHORT_CELL_COLUMNS;
        if !near_previous || !matches_short_cell_template(self.anchor, band) {
            *self = Self::default();
            if !full {
                return 0;
            }
            self.anchor = band;
        }
        self.rows += 1;
        self.full_rows += usize::from(full);
        self.marks += band_marks;
        if self.rows >= MIN_SHORT_CELL_ROWS
            && self.full_rows >= MIN_FULL_SHORT_CELL_ROWS
            && self.full_rows < self.rows
            && self.marks >= super::MIN_UNCOVERED_MARKS
        {
            self.marks
        } else {
            0
        }
    }
}

/// Each cell must have one matching lane and leave later cells their own lanes.
fn matches_short_cell_template(anchor: &[&Row], band: &[&Row]) -> bool {
    let mut next_lane = 0;
    for cell in band {
        let mut matches = anchor
            .iter()
            .enumerate()
            .filter(|&(_, lane)| same_short_cell_edges(lane, cell));
        let Some((lane, _)) = matches.next() else {
            return false;
        };
        if lane < next_lane || matches.next().is_some() {
            return false;
        }
        next_lane = lane + 1;
    }
    true
}

fn same_short_cell_columns(anchor: &[&Row], band: &[&Row]) -> bool {
    anchor.len() == band.len() && anchor.iter().zip(band).all(|(a, b)| same_short_cell_edges(a, b))
}

fn same_short_cell_edges(a: &Row, b: &Row) -> bool {
    let (a, b) = (a.bounds, b.bounds);
    let tolerance = (a.height().min(b.height()) * 0.5) as usize;
    a.x0.abs_diff(b.x0) <= tolerance && a.x1.abs_diff(b.x1) <= tolerance
}

/// The gap between the last mark of a row and `mark`, when `mark` continues the row.
fn joining_gap(last: &Mark, mark: &Mark) -> Option<usize> {
    let (short, tall) = (last.height().min(mark.height()), last.height().max(mark.height()));
    let overlap = (mark.y1.min(last.y1) + 1).saturating_sub(mark.y0.max(last.y0)) as f32;
    let gap = mark.x0.saturating_sub(last.x1);
    (overlap >= 0.5 * short && tall <= 2.5 * short && gap as f32 <= 1.5 * tall).then_some(gap)
}

#[cfg(test)]
#[path = "uncovered/row_matching_tests.rs"]
mod row_matching_tests;

#[cfg(test)]
pub(super) use row_matching_tests::with_page_work_comparison;
