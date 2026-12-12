//! RGBA snapshots of the part of a pixmap that a group can change.
//!
//! A soft-masked transparency group and a knockout group each keep the parent's pixels from
//! before the group so they can blend against or restore them. Outside the pixels the group can
//! change, the pixmap after the group equals the snapshot, and both the soft-mask blend
//! (`m * p + (1 - m) * p`) and the knockout merge leave such a pixel as it is, so a snapshot
//! holds only the rectangle the group can change instead of the whole page.

use tiny_skia::{Mask, Pixmap};

/// A rectangle of whole pixels, `left..right` by `top..bottom`, within one raster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct PixelRect {
    left: usize,
    top: usize,
    right: usize,
    bottom: usize,
}

impl PixelRect {
    pub(super) fn full(width: usize, height: usize) -> Self {
        Self {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        }
    }

    fn width(self) -> usize {
        self.right - self.left
    }

    /// The smallest rectangle holding every pixel of a `width`-wide raster for which `touched`
    /// returns true, or `None` when it returns false for every pixel.
    fn bounding(width: usize, height: usize, mut touched: impl FnMut(usize) -> bool) -> Option<Self> {
        let mut bounds: Option<Self> = None;
        for y in 0..height {
            let row = y * width;
            let Some(first) = (0..width).find(|&x| touched(row + x)) else {
                continue;
            };
            let last = (first..width).rev().find(|&x| touched(row + x)).unwrap_or(first);
            let rect = bounds.get_or_insert(Self {
                left: first,
                top: y,
                right: last + 1,
                bottom: y + 1,
            });
            rect.left = rect.left.min(first);
            rect.right = rect.right.max(last + 1);
            rect.bottom = y + 1;
        }
        bounds
    }
}

/// The pixels where compositing `group` onto `parent` can change `parent`: where an isolated
/// group is not fully transparent, or where a non-isolated group (which starts as a copy of the
/// parent) differs from it. A transparent source and an unchanged backdrop composite to the
/// parent's own bytes under every blend mode, opacity and clip.
pub(super) fn group_change_bounds(parent: &Pixmap, group: &Pixmap, isolated: bool) -> Option<PixelRect> {
    let width = parent.width() as usize;
    let height = parent.height() as usize;
    let parent = parent.data().as_chunks::<4>().0;
    let group = group.data().as_chunks::<4>().0;
    if isolated {
        PixelRect::bounding(width, height, |pixel| group[pixel] != [0; 4])
    } else {
        PixelRect::bounding(width, height, |pixel| group[pixel] != parent[pixel])
    }
}

/// The pixels a clip mask lets paint reach: those with non-zero coverage.
pub(super) fn mask_coverage_bounds(mask: &Mask) -> Option<PixelRect> {
    let data = mask.data();
    PixelRect::bounding(mask.width() as usize, mask.height() as usize, |pixel| data[pixel] != 0)
}

/// The bytes of one rectangle of an RGBA pixmap, row after row.
pub(super) struct RgbaSnapshot {
    rect: Option<PixelRect>,
    stride: usize,
    data: Vec<u8>,
}

impl RgbaSnapshot {
    /// Every pixel of `pixmap`.
    pub(super) fn full(pixmap: &Pixmap) -> Self {
        let rect = PixelRect::full(pixmap.width() as usize, pixmap.height() as usize);
        Self {
            rect: Some(rect),
            stride: rect.width(),
            data: pixmap.data().to_vec(),
        }
    }

    /// The pixels of `pixmap` inside `rect`; `None` holds no pixels.
    pub(super) fn region(pixmap: &Pixmap, rect: Option<PixelRect>) -> Self {
        let stride = pixmap.width() as usize;
        let mut data = Vec::with_capacity(rect.map_or(0, |rect| rect.width() * (rect.bottom - rect.top) * 4));
        if let Some(rect) = rect {
            for y in rect.top..rect.bottom {
                let start = (y * stride + rect.left) * 4;
                data.extend_from_slice(&pixmap.data()[start..start + rect.width() * 4]);
            }
        }
        Self { rect, stride, data }
    }

    #[cfg(test)]
    pub(super) fn byte_len(&self) -> usize {
        self.data.len()
    }

    /// Bytes per held row; never zero, so an empty snapshot yields no rows.
    fn row_bytes(&self) -> usize {
        self.rect.map_or(4, |rect| rect.width() * 4).max(4)
    }

    /// The raster index of the first pixel of held row `row`.
    fn row_start(rect: Option<PixelRect>, stride: usize, row: usize) -> usize {
        rect.map_or(0, |rect| (rect.top + row) * stride + rect.left)
    }

    /// Each held row as the raster index of its first pixel and its RGBA bytes.
    pub(super) fn rows(&self) -> impl Iterator<Item = (usize, &[u8])> {
        let (rect, stride) = (self.rect, self.stride);
        self.data
            .chunks_exact(self.row_bytes())
            .enumerate()
            .map(move |(row, bytes)| (Self::row_start(rect, stride, row), bytes))
    }

    /// Each held row mutably, as [`Self::rows`] gives it.
    pub(super) fn rows_mut(&mut self) -> impl Iterator<Item = (usize, &mut [u8])> {
        let (rect, stride, row_bytes) = (self.rect, self.stride, self.row_bytes());
        self.data
            .chunks_exact_mut(row_bytes)
            .enumerate()
            .map(move |(row, bytes)| (Self::row_start(rect, stride, row), bytes))
    }

    /// Whether raster pixel `pixel` is one of the held pixels.
    pub(super) fn holds(&self, pixel: usize) -> bool {
        let (x, y) = (pixel % self.stride, pixel / self.stride);
        self.rect
            .is_some_and(|rect| (rect.left..rect.right).contains(&x) && (rect.top..rect.bottom).contains(&y))
    }

    /// Write the held pixels back into `pixmap`, which must be the raster they were taken from.
    pub(super) fn restore(&self, pixmap: &mut Pixmap) {
        let data = pixmap.data_mut();
        for (first, bytes) in self.rows() {
            data[first * 4..first * 4 + bytes.len()].copy_from_slice(bytes);
        }
    }
}

impl super::PageRenderer {
    /// Snapshot `bounds` of `pixmap`, or all of it when a test asks for the whole-page control.
    pub(super) fn group_snapshot(&self, pixmap: &Pixmap, bounds: Option<PixelRect>) -> RgbaSnapshot {
        #[cfg(test)]
        let bounds = if self.full_group_snapshots {
            Some(PixelRect::full(pixmap.width() as usize, pixmap.height() as usize))
        } else {
            bounds
        };
        let snapshot = RgbaSnapshot::region(pixmap, bounds);
        #[cfg(test)]
        self.rgba_snapshot_bytes
            .fetch_add(snapshot.byte_len(), std::sync::atomic::Ordering::Relaxed);
        snapshot
    }
}

#[cfg(test)]
#[path = "region_snapshot_tests.rs"]
mod tests;
