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
    /// Every pixel of `pixmap`, as the bounds of a paint that may reach all of them.
    pub(super) fn of(pixmap: &Pixmap) -> Option<Self> {
        Some(Self::full(pixmap.width() as usize, pixmap.height() as usize))
    }

    pub(super) fn full(width: usize, height: usize) -> Self {
        Self {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        }
    }

    /// The pixels both rectangles hold, or `None` when they share none.
    pub(super) fn intersect(self, other: Self) -> Option<Self> {
        let rect = Self {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
    }

    /// The smallest rectangle holding both `held` and `rect`.
    pub(super) fn including(held: Option<Self>, rect: tiny_skia::IntRect) -> Self {
        let rect = Self {
            left: rect.left().max(0) as usize,
            top: rect.top().max(0) as usize,
            right: rect.right().max(0) as usize,
            bottom: rect.bottom().max(0) as usize,
        };
        held.map_or(rect, |held| Self {
            left: held.left.min(rect.left),
            top: held.top.min(rect.top),
            right: held.right.max(rect.right),
            bottom: held.bottom.max(rect.bottom),
        })
    }

    fn width(self) -> usize {
        self.right - self.left
    }

    /// The whole-pixel rectangle holding `bounds` grown by `margin` on every side, clipped to a
    /// `width` by `height` raster; `None` when it holds no pixel.
    pub(super) fn around(bounds: tiny_skia::Rect, margin: f32, width: usize, height: usize) -> Option<Self> {
        let clamp = |value: f32, limit: usize| value.clamp(0.0, limit as f32) as usize;
        let rect = Self {
            left: clamp((bounds.left() - margin).floor(), width),
            top: clamp((bounds.top() - margin).floor(), height),
            right: clamp((bounds.right() + margin).ceil(), width),
            bottom: clamp((bounds.bottom() + margin).ceil(), height),
        };
        (rect.left < rect.right && rect.top < rect.bottom).then_some(rect)
    }

    /// The raster index of each pixel in the rectangle, row after row, in a `stride`-wide raster.
    fn pixels(self, stride: usize) -> impl Iterator<Item = usize> {
        (self.top..self.bottom).flat_map(move |y| (y * stride + self.left)..(y * stride + self.right))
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

/// A whole-raster copy of an RGBA pixmap in which only the pixels inside one rectangle are filled.
///
/// A paint changes nothing outside the rectangle it can reach, and every consumer of a paint
/// snapshot either skips pixels the paint left alone or reads only coverage-selected pixels, so
/// the pixels outside it are never read. The copy keeps the raster's size and indexing but the
/// allocator hands back zeroed pages for the unfilled rows, which are never written.
pub(super) struct PaintSnapshot {
    rect: Option<PixelRect>,
    stride: usize,
    data: Vec<u8>,
}

impl PaintSnapshot {
    /// The pixels of `pixmap` inside `rect`; `None` holds no pixels.
    pub(super) fn take(pixmap: &Pixmap, rect: Option<PixelRect>) -> Self {
        let stride = pixmap.width() as usize;
        let source = pixmap.data();
        let data = match rect {
            Some(held) if held == PixelRect::full(stride, pixmap.height() as usize) => source.to_vec(),
            _ => {
                let mut data = vec![0u8; source.len()];
                if let Some(held) = rect {
                    for y in held.top..held.bottom {
                        let start = (y * stride + held.left) * 4;
                        let end = start + held.width() * 4;
                        data[start..end].copy_from_slice(&source[start..end]);
                    }
                }
                data
            }
        };
        Self { rect, stride, data }
    }

    /// The raster index of every pixel the snapshot holds.
    pub(super) fn pixels(&self) -> impl Iterator<Item = usize> {
        let stride = self.stride;
        self.rect.into_iter().flat_map(move |rect| rect.pixels(stride))
    }

    #[cfg(test)]
    pub(super) fn held_bytes(&self) -> usize {
        self.rect.map_or(0, |rect| rect.width() * (rect.bottom - rect.top) * 4)
    }
}

impl std::ops::Deref for PaintSnapshot {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        &self.data
    }
}

/// Device pixels beyond a path's geometry that anti-aliasing and hairline strokes can reach.
const PATH_PIXEL_MARGIN: f32 = 2.0;

/// The pixels a fill or stroke of `path` under `transform` can change in `pixmap`: the path's
/// device bounds, grown for anti-aliasing and, for a stroke, by the farthest a join or cap reaches
/// from the outline. The whole raster when the bounds are not finite.
pub(super) fn path_paint_bounds(
    pixmap: &Pixmap,
    path: &tiny_skia::Path,
    transform: tiny_skia::Transform,
    stroke: Option<&crate::content::graphics_state::GraphicsState>,
) -> Option<PixelRect> {
    let whole = PixelRect::of(pixmap);
    let Some(device) = path.bounds().transform(transform) else {
        return whole;
    };
    let reach = stroke.map_or(0.0, |gs| {
        // f64: squaring tiny f32 coefficients underflows to zero while a huge width still reaches.
        let (sx, kx, ky, sy) = (
            f64::from(transform.sx),
            f64::from(transform.kx),
            f64::from(transform.ky),
            f64::from(transform.sy),
        );
        let scale = (sx * sx + kx * kx + ky * ky + sy * sy).sqrt();
        let miter = f64::from(gs.miter_limit.max(std::f32::consts::SQRT_2));
        (f64::from(gs.line_width.abs()) / 2.0 * scale * miter) as f32
    });
    let margin = PATH_PIXEL_MARGIN + reach;
    if !margin.is_finite() {
        return whole;
    }
    PixelRect::around(device, margin, pixmap.width() as usize, pixmap.height() as usize)
}

/// The pixels an image or stencil drawn onto the unit square under `transform` can change in
/// `pixmap`. A pre-resized blit rounds its size by under a pixel, which the margin covers. The
/// whole raster when the bounds are not finite.
pub(super) fn image_paint_bounds(pixmap: &Pixmap, transform: tiny_skia::Transform) -> Option<PixelRect> {
    let Some(device) = tiny_skia::Rect::from_xywh(0.0, 0.0, 1.0, 1.0).and_then(|unit| unit.transform(transform)) else {
        return PixelRect::of(pixmap);
    };
    PixelRect::around(
        device,
        PATH_PIXEL_MARGIN,
        pixmap.width() as usize,
        pixmap.height() as usize,
    )
}

/// The pixels a paint that fills the clip, such as `sh`, can change in `pixmap`. The whole raster
/// without a clip of the raster's own size.
pub(super) fn clip_paint_bounds(pixmap: &Pixmap, clip: Option<&Mask>) -> Option<PixelRect> {
    match clip {
        Some(mask) if mask.width() == pixmap.width() && mask.height() == pixmap.height() => mask_coverage_bounds(mask),
        _ => PixelRect::of(pixmap),
    }
}

/// The pixels a form XObject's content can change in `pixmap`: what the clip in force lets paint
/// reach, within the form's `/BBox` (`bbox`, in form space under `transform`) when it has one that
/// clips. A box too large to rasterise clips nothing, so it narrows nothing either.
pub(super) fn form_paint_bounds(
    pixmap: &Pixmap,
    bbox: Option<tiny_skia::Rect>,
    transform: tiny_skia::Transform,
    clip: Option<&Mask>,
) -> Option<PixelRect> {
    let clipped = clip_paint_bounds(pixmap, clip)?;
    let Some(bbox) = bbox else {
        return Some(clipped);
    };
    let path = tiny_skia::PathBuilder::from_rect(bbox);
    let (width, height) = (pixmap.width(), pixmap.height());
    if !crate::rendering::device_bounds_rasterizable(&path, transform) {
        let off_raster = crate::rendering::device_bounds_miss_pixmap(&path, transform, width, height);
        return (!off_raster).then_some(clipped);
    }
    let Some(device) = bbox.transform(transform) else {
        return Some(clipped);
    };
    PixelRect::around(device, PATH_PIXEL_MARGIN, width as usize, height as usize)?.intersect(clipped)
}

/// The bytes of one rectangle of an RGBA pixmap, row after row.
pub(super) struct RgbaSnapshot {
    rect: Option<PixelRect>,
    stride: usize,
    data: Vec<u8>,
}

impl RgbaSnapshot {
    /// Every pixel of `pixmap`.
    #[cfg(test)]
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
    /// Snapshot the pixels of `pixmap` inside `bounds`, or all of them when a test asks for the
    /// whole-page control.
    pub(super) fn paint_snapshot(&self, pixmap: &Pixmap, bounds: Option<PixelRect>) -> PaintSnapshot {
        #[cfg(test)]
        let bounds = if self.full_group_snapshots {
            Some(PixelRect::full(pixmap.width() as usize, pixmap.height() as usize))
        } else {
            bounds
        };
        let snapshot = PaintSnapshot::take(pixmap, bounds);
        #[cfg(test)]
        self.rgba_snapshot_bytes
            .fetch_add(snapshot.held_bytes(), std::sync::atomic::Ordering::Relaxed);
        snapshot
    }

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
