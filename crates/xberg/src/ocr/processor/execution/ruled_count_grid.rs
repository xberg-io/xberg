//! Recover unread counts only from a closed grid in the original standalone image.

use std::ops::Range;

use image::RgbImage;

use crate::security::SecurityLimits;
use crate::table_core::HocrWord;
use crate::types::OcrTableBoundingBox as Bounds;

const MIN_BODY_ROWS: usize = 3;
const MAX_BODY_ROWS: usize = 8;
const MAX_SEARCH_PIXELS: u64 = 256 * 1024;
const MAX_RULE_THICKNESS: u32 = 8;
const MIN_INK_EXTENT: u32 = 4;
const INK_THRESHOLD: u8 = 128;
const MIN_PAPER_CHANNEL: u8 = 250;

pub(super) fn fits_cell_budget(body_rows: usize, max_table_cells: usize) -> bool {
    (MIN_BODY_ROWS..=MAX_BODY_ROWS).contains(&body_rows) && (body_rows + 1) * 2 <= max_table_cells
}

pub(super) struct CountWords<'a> {
    pub(super) header: [&'a HocrWord; 2],
    pub(super) labels: &'a [&'a HocrWord],
}

impl CountWords<'_> {
    /// Each source occurrence the output rectangle can claim belongs to exactly one recognized cell.
    fn owns_read_boxes(&self, read_boxes: &[HocrWord], bounds: Bounds) -> bool {
        let mut matched = [false; MAX_BODY_ROWS + 2];
        for word in read_boxes.iter().filter(|word| intersects(word_bounds(word), bounds)) {
            let Some(index) = self.header.iter().chain(self.labels).position(|seed| {
                seed.left == word.left
                    && seed.top == word.top
                    && seed.width == word.width
                    && seed.height == word.height
                    && seed.text == word.text
            }) else {
                return false;
            };
            if std::mem::replace(&mut matched[index], true) {
                return false;
            }
        }
        matched[..self.labels.len() + 2].iter().all(|seen| *seen)
    }
}

pub(super) struct CountGrid {
    pub(super) bounds: Bounds,
    pub(super) crops: Vec<Option<Bounds>>,
}

impl CountGrid {
    pub(super) fn prove(
        source: &RgbImage,
        processed: (u32, u32),
        words: CountWords<'_>,
        read_boxes: &[HocrWord],
        limits: &SecurityLimits,
        stopped: &dyn Fn() -> bool,
    ) -> Option<Self> {
        let rows = words.labels.len();
        if !fits_cell_budget(rows, limits.max_table_cells) {
            return None;
        }
        let frame = source.dimensions();
        let [first_header, count_header] = words.header.map(word_bounds);
        let first = rescale(first_header, processed, frame)?;
        let count = rescale(count_header, processed, frame)?;
        let last = rescale(word_bounds(words.labels[rows - 1]), processed, frame)?;
        let height = first.bottom.checked_sub(first.top)?.max(1);
        let search = Bounds {
            left: first.left.saturating_sub(height.saturating_mul(2)),
            top: first.top.min(count.top).saturating_sub(height.saturating_mul(2)),
            right: count.right.saturating_add(height.saturating_mul(6)).min(frame.0),
            bottom: last.bottom.saturating_add(height.saturating_mul(2)).min(frame.1),
        };
        let pixels = area(search)?;
        // Vertical and horizontal scans, intersection validation, and all interior crops below
        // each visit at most the search area once. ~keep
        let work = pixels
            .checked_mul(4)?
            .checked_add(u64::try_from(read_boxes.len().checked_mul(rows + 2)?).ok()?)?;
        if pixels > MAX_SEARCH_PIXELS || work > u64::try_from(limits.max_iterations).ok()? || stopped() {
            return None;
        }

        let seed_top = first.top + height / 2;
        let seed_bottom = last.top + (last.bottom - last.top) / 2;
        if seed_bottom <= seed_top.saturating_add(height) {
            return None;
        }
        let vertical = rules(search.left..search.right, 3, |x| {
            (seed_top..=seed_bottom).all(|y| dark(source.get_pixel(x, y).0))
        })?;
        let left = vertical[0].start;
        let right = vertical[2].end;
        let horizontal = rules(search.top..search.bottom, rows + 2, |y| {
            (center(&vertical[0])..=center(&vertical[2])).all(|x| dark(source.get_pixel(x, y).0))
        })?;
        let top = horizontal[0].start;
        let bottom = horizontal[rows + 1].end;
        if stopped()
            || vertical.iter().any(|rule| {
                !(center(&horizontal[0])..=center(&horizontal[rows + 1]))
                    .all(|y| dark(source.get_pixel(center(rule), y).0))
            })
        {
            return None;
        }

        let outer = Bounds {
            left,
            top,
            right,
            bottom,
        };
        let bounds = rescale(outer, frame, processed)?;
        let cell = |row: usize, column: usize| {
            let interior = Bounds {
                left: vertical[column].end,
                top: horizontal[row].end,
                right: vertical[column + 1].start,
                bottom: horizontal[row + 1].start,
            };
            (area(interior)? >= u64::from(MIN_INK_EXTENT * MIN_INK_EXTENT)).then_some(interior)
        };
        if !contains(cell(0, 0)?, first) || !contains(cell(0, 1)?, count) {
            return None;
        }
        for (index, word) in words.labels.iter().enumerate() {
            if !contains(cell(index + 1, 0)?, rescale(word_bounds(word), processed, frame)?) {
                return None;
            }
        }
        if !words.owns_read_boxes(read_boxes, bounds) {
            return None;
        }
        let crops = (1..=rows)
            .map(|row| ink_crop(source, cell(row, 1)?))
            .collect::<Option<Vec<_>>>()?;
        crops.iter().any(Option::is_some).then_some(Self { bounds, crops })
    }
}

/// Collapse adjacent dark strokes into bounded rules; extra bands make the grid ambiguous.
fn rules(range: Range<u32>, expected: usize, dark_at: impl Fn(u32) -> bool) -> Option<Vec<Range<u32>>> {
    let mut bands = Vec::<Range<u32>>::with_capacity(expected);
    for position in range {
        if !dark_at(position) {
            continue;
        }
        if let Some(band) = bands.last_mut().filter(|band| band.end == position) {
            band.end += 1;
            if band.end - band.start > MAX_RULE_THICKNESS {
                return None;
            }
        } else {
            if bands.len() == expected {
                return None;
            }
            bands.push(position..position + 1);
        }
    }
    (bands.len() == expected).then_some(bands)
}

fn center(rule: &Range<u32>) -> u32 {
    rule.start + (rule.end - rule.start - 1) / 2
}

fn dark(pixel: [u8; 3]) -> bool {
    pixel.into_iter().all(|value| value < INK_THRESHOLD)
}

/// A cell with no ink stays blank. Recognizable ink needs quiet padding inside its own cell.
fn ink_crop(source: &RgbImage, cell: Bounds) -> Option<Option<Bounds>> {
    let mut ink = Bounds {
        left: cell.right,
        top: cell.bottom,
        right: cell.left,
        bottom: cell.top,
    };
    let mut only_paper = true;
    for y in cell.top..cell.bottom {
        for x in cell.left..cell.right {
            let pixel = source.get_pixel(x, y).0;
            if dark(pixel) {
                ink.left = ink.left.min(x);
                ink.top = ink.top.min(y);
                ink.right = ink.right.max(x + 1);
                ink.bottom = ink.bottom.max(y + 1);
            } else if pixel.into_iter().any(|channel| channel < MIN_PAPER_CHANNEL) {
                only_paper = false;
            }
        }
    }
    if ink.left == cell.right {
        // A visible stroke can fail the dark-ruling threshold without being paper. ~keep
        return only_paper.then_some(None);
    }
    let height = ink.bottom.checked_sub(ink.top)?;
    if height < MIN_INK_EXTENT || ink.right.checked_sub(ink.left)? < MIN_INK_EXTENT {
        return None;
    }
    let pad = (height / 3).clamp(3, 12);
    let crop = Bounds {
        left: ink.left.checked_sub(pad)?,
        top: ink.top.checked_sub(pad)?,
        right: ink.right.checked_add(pad)?,
        bottom: ink.bottom.checked_add(pad)?,
    };
    contains(cell, crop).then_some(Some(crop))
}

fn word_bounds(word: &HocrWord) -> Bounds {
    Bounds {
        left: word.left,
        top: word.top,
        right: word.right(),
        bottom: word.top.saturating_add(word.height),
    }
}

pub(super) fn area(bounds: Bounds) -> Option<u64> {
    Some(u64::from(bounds.right.checked_sub(bounds.left)?) * u64::from(bounds.bottom.checked_sub(bounds.top)?))
}

fn contains(outer: Bounds, inner: Bounds) -> bool {
    inner.left >= outer.left && inner.top >= outer.top && inner.right <= outer.right && inner.bottom <= outer.bottom
}

fn intersects(a: Bounds, b: Bounds) -> bool {
    a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom
}

fn rescale(bounds: Bounds, from: (u32, u32), to: (u32, u32)) -> Option<Bounds> {
    if from.0 == 0
        || from.1 == 0
        || !contains(
            Bounds {
                left: 0,
                top: 0,
                right: from.0,
                bottom: from.1,
            },
            bounds,
        )
    {
        return None;
    }
    let floor = |value, from, to| (u64::from(value) * u64::from(to) / u64::from(from)) as u32;
    let ceil = |value, from, to| (u64::from(value) * u64::from(to)).div_ceil(u64::from(from)) as u32;
    Some(Bounds {
        left: floor(bounds.left, from.0, to.0),
        top: floor(bounds.top, from.1, to.1),
        right: ceil(bounds.right, from.0, to.0),
        bottom: ceil(bounds.bottom, from.1, to.1),
    })
}

#[cfg(test)]
mod tests;
