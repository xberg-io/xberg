//! Snapshots of the part of a raster that a paint or a group can change.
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

    pub(super) fn left(self) -> usize {
        self.left
    }

    pub(super) fn top(self) -> usize {
        self.top
    }

    pub(super) fn width(self) -> usize {
        self.right - self.left
    }

    pub(super) fn height(self) -> usize {
        self.bottom - self.top
    }

    fn area(self) -> usize {
        self.width() * self.height()
    }

    /// The row-after-row index inside this rectangle of `parent`, in a `parent_width`-wide raster.
    pub(super) fn parent_to_local(self, parent: usize, parent_width: usize) -> Option<usize> {
        let (x, y) = (parent % parent_width, parent / parent_width);
        if (self.left..self.right).contains(&x) && (self.top..self.bottom).contains(&y) {
            Some((y - self.top) * self.width() + (x - self.left))
        } else {
            None
        }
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
#[cfg(test)]
pub(super) fn group_change_bounds(parent: &Pixmap, group: &Pixmap, isolated: bool) -> Option<PixelRect> {
    let rect = PixelRect::full(parent.width() as usize, parent.height() as usize);
    group_change_bounds_in(parent, group, isolated, rect)
}

/// [`group_change_bounds`] for a group canvas holding `rect` of `parent`.
pub(super) fn group_change_bounds_in(
    parent: &Pixmap,
    group: &Pixmap,
    isolated: bool,
    rect: PixelRect,
) -> Option<PixelRect> {
    let parent_width = parent.width() as usize;
    let group_width = group.width() as usize;
    let parent_pixels = parent.data().as_chunks::<4>().0;
    let group_pixels = group.data().as_chunks::<4>().0;
    let mut bounds: Option<PixelRect> = None;
    for row in 0..group.height() as usize {
        let group_row = row * group_width;
        let parent_row = (rect.top() + row) * parent_width + rect.left();
        let touched = |column: usize| {
            let pixel = group_pixels[group_row + column];
            if isolated {
                pixel != [0; 4]
            } else {
                pixel != parent_pixels[parent_row + column]
            }
        };
        let Some(first) = (0..group_width).find(|&column| touched(column)) else {
            continue;
        };
        let last = (first..group_width)
            .rev()
            .find(|&column| touched(column))
            .unwrap_or(first);
        let row_bounds = PixelRect {
            left: rect.left() + first,
            top: rect.top() + row,
            right: rect.left() + last + 1,
            bottom: rect.top() + row + 1,
        };
        bounds = Some(match bounds {
            None => row_bounds,
            Some(mut held) => {
                held.left = held.left.min(row_bounds.left);
                held.right = held.right.max(row_bounds.right);
                held.bottom = row_bounds.bottom;
                held
            }
        });
    }
    bounds
}

/// The pixels a clip mask lets paint reach: those with non-zero coverage.
pub(super) fn mask_coverage_bounds(mask: &Mask) -> Option<PixelRect> {
    let data = mask.data();
    PixelRect::bounding(mask.width() as usize, mask.height() as usize, |pixel| data[pixel] != 0)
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

/// The bytes of one rectangle of a raster, row after row, for each plane stacked in it, with
/// `CHANNELS` bytes per pixel.
///
/// A paint changes nothing outside the rectangle it can reach, and every consumer of a snapshot
/// either skips pixels the paint left alone or reads only coverage-selected pixels, so the pixels
/// outside it are not held.
pub(super) struct RegionSnapshot<const CHANNELS: usize> {
    rect: Option<PixelRect>,
    stride: usize,
    plane_pixels: usize,
    data: Vec<u8>,
}

/// An RGBA pixmap, or a packed CMYK plane of the same layout.
pub(super) type RgbaSnapshot = RegionSnapshot<4>;

impl<const CHANNELS: usize> RegionSnapshot<CHANNELS> {
    /// The pixels inside `rect` of every `width` by `height` plane in `source`; `None` holds no
    /// pixels.
    pub(super) fn of(source: &[u8], (width, height): (u32, u32), rect: Option<PixelRect>) -> Self {
        let stride = width as usize;
        let plane_pixels = stride * height as usize;
        let planes = source.len().checked_div(plane_pixels * CHANNELS).unwrap_or(0);
        let mut data = Vec::with_capacity(rect.map_or(0, |rect| rect.area() * CHANNELS * planes));
        if let Some(rect) = rect {
            for plane in 0..planes {
                for y in rect.top..rect.bottom {
                    let start = (plane * plane_pixels + y * stride + rect.left) * CHANNELS;
                    data.extend_from_slice(&source[start..start + rect.width() * CHANNELS]);
                }
            }
        }
        Self {
            rect,
            stride,
            plane_pixels,
            data,
        }
    }

    #[cfg(test)]
    pub(super) fn byte_len(&self) -> usize {
        self.data.len()
    }

    #[cfg(test)]
    pub(super) fn capacity(&self) -> usize {
        self.data.capacity()
    }

    /// The rectangle of pixels the snapshot holds.
    pub(super) fn bounds(&self) -> Option<PixelRect> {
        self.rect
    }

    /// Zero every held pixel in `dest`, which must be the raster the snapshot was taken from.
    pub(super) fn clear(&self, dest: &mut [u8]) {
        for (first, bytes) in self.rows() {
            dest[first * CHANNELS..first * CHANNELS + bytes.len()].fill(0);
        }
    }

    /// Bytes per held row; never zero, so an empty snapshot yields no rows.
    fn row_bytes(&self) -> usize {
        self.rect.map_or(CHANNELS, |rect| rect.width() * CHANNELS).max(CHANNELS)
    }

    /// The pixel index, counted through the stacked planes, of the first pixel of held row `row`.
    fn row_start(rect: Option<PixelRect>, stride: usize, plane_pixels: usize, row: usize) -> usize {
        rect.map_or(0, |rect| {
            let height = rect.bottom - rect.top;
            (row / height) * plane_pixels + (rect.top + row % height) * stride + rect.left
        })
    }

    /// Each held row as the pixel index of its first pixel and its bytes.
    pub(super) fn rows(&self) -> impl Iterator<Item = (usize, &[u8])> {
        let (rect, stride, plane_pixels) = (self.rect, self.stride, self.plane_pixels);
        self.data
            .chunks_exact(self.row_bytes())
            .enumerate()
            .map(move |(row, bytes)| (Self::row_start(rect, stride, plane_pixels, row), bytes))
    }

    /// Each held row mutably, as [`Self::rows`] gives it.
    pub(super) fn rows_mut(&mut self) -> impl Iterator<Item = (usize, &mut [u8])> {
        let (rect, stride, plane_pixels, row_bytes) = (self.rect, self.stride, self.plane_pixels, self.row_bytes());
        self.data
            .chunks_exact_mut(row_bytes)
            .enumerate()
            .map(move |(row, bytes)| (Self::row_start(rect, stride, plane_pixels, row), bytes))
    }

    /// Whether `pixel`, counted through the stacked planes, is one of the held pixels.
    pub(super) fn holds(&self, pixel: usize) -> bool {
        let pixel = pixel % self.plane_pixels;
        let (x, y) = (pixel % self.stride, pixel / self.stride);
        self.rect
            .is_some_and(|rect| (rect.left..rect.right).contains(&x) && (rect.top..rect.bottom).contains(&y))
    }

    /// Each held row of one stacked plane, as the raster pixel index of its first pixel and its
    /// bytes.
    pub(super) fn plane_rows(&self, plane: usize) -> impl Iterator<Item = (usize, &[u8])> {
        let (rect, stride, plane_pixels) = (self.rect, self.stride, self.plane_pixels);
        let row_bytes = rect.map_or(0, |rect| rect.width() * CHANNELS);
        let rows = rect.map_or(0, |rect| rect.bottom - rect.top);
        let plane_bytes = rows * row_bytes;
        let start = plane * plane_bytes;
        let data: &[u8] = if plane_bytes > 0 && start + plane_bytes <= self.data.len() {
            &self.data[start..start + plane_bytes]
        } else {
            &[]
        };
        data.chunks_exact(row_bytes.max(CHANNELS))
            .enumerate()
            .map(move |(row, bytes)| {
                let first = rect.map_or(0, |rect| plane * plane_pixels + (rect.top + row) * stride + rect.left);
                (first, bytes)
            })
    }

    /// The raster index of every held pixel of one plane.
    pub(super) fn pixels(&self) -> impl Iterator<Item = usize> + use<CHANNELS> {
        let stride = self.stride;
        self.rect.into_iter().flat_map(move |rect| rect.pixels(stride))
    }

    /// The bytes of `pixel` in the first plane; zero outside the rectangle.
    pub(super) fn pixel(&self, pixel: usize) -> [u8; CHANNELS] {
        let mut bytes = [0; CHANNELS];
        let (x, y) = (pixel % self.stride, pixel / self.stride);
        if let Some(rect) = self.rect
            && (rect.left..rect.right).contains(&x)
            && (rect.top..rect.bottom).contains(&y)
        {
            let start = ((y - rect.top) * rect.width() + (x - rect.left)) * CHANNELS;
            bytes.copy_from_slice(&self.data[start..start + CHANNELS]);
        }
        bytes
    }

    /// Write the held pixels back into `dest`, which must be the raster they were taken from.
    pub(super) fn restore(&self, dest: &mut [u8]) {
        for (first, bytes) in self.rows() {
            dest[first * CHANNELS..first * CHANNELS + bytes.len()].copy_from_slice(bytes);
        }
    }
}

impl RgbaSnapshot {
    /// Every pixel of `pixmap`.
    #[cfg(test)]
    pub(super) fn full(pixmap: &Pixmap) -> Self {
        let rect = PixelRect::full(pixmap.width() as usize, pixmap.height() as usize);
        Self::region(pixmap, Some(rect))
    }

    /// The pixels of `pixmap` inside `rect`; `None` holds no pixels.
    pub(super) fn region(pixmap: &Pixmap, rect: Option<PixelRect>) -> Self {
        Self::of(pixmap.data(), (pixmap.width(), pixmap.height()), rect)
    }
}

impl RegionSnapshot<1> {
    /// The alpha bytes of `pixmap` inside `rect`; `None` holds no pixels.
    pub(super) fn alpha(pixmap: &Pixmap, rect: Option<PixelRect>) -> Self {
        let stride = pixmap.width() as usize;
        let mut data = Vec::with_capacity(rect.map_or(0, PixelRect::area));
        if let Some(rect) = rect {
            let pixels = pixmap.data().as_chunks::<4>().0;
            for y in rect.top..rect.bottom {
                let start = y * stride + rect.left;
                data.extend(pixels[start..start + rect.width()].iter().map(|pixel| pixel[3]));
            }
        }
        Self {
            rect,
            stride,
            plane_pixels: stride * pixmap.height() as usize,
            data,
        }
    }
}

/// How the spot mirror finds the pixels a paint reached.
pub(super) enum SpotMirror {
    /// From the coverage mask of the painted path.
    Coverage,
    /// From the difference to the pixels before the paint.
    Diff(RgbaSnapshot),
}

impl super::PageRenderer {
    /// The bounds a snapshot holds: `bounds`, or the whole raster when a test asks for the
    /// whole-page control.
    pub(super) fn snapshot_bounds(&self, _width: u32, _height: u32, bounds: Option<PixelRect>) -> Option<PixelRect> {
        #[cfg(test)]
        if self.full_group_snapshots {
            return Some(PixelRect::full(_width as usize, _height as usize));
        }
        bounds
    }

    /// The parent-canvas rectangle a transparency group renders into: `bounds`, or the whole
    /// raster when a test asks for the whole-page control or no bounds were found.
    pub(super) fn group_canvas_bounds(&self, pixmap: &Pixmap, bounds: Option<PixelRect>) -> PixelRect {
        #[cfg(test)]
        if self.full_group_snapshots {
            return PixelRect::full(pixmap.width() as usize, pixmap.height() as usize);
        }
        bounds.unwrap_or_else(|| PixelRect::full(pixmap.width() as usize, pixmap.height() as usize))
    }

    /// Snapshot the pixels of `pixmap` inside `bounds`.
    pub(super) fn rgba_snapshot(&self, pixmap: &Pixmap, bounds: Option<PixelRect>) -> RgbaSnapshot {
        let bounds = self.snapshot_bounds(pixmap.width(), pixmap.height(), bounds);
        let snapshot = RgbaSnapshot::region(pixmap, bounds);
        #[cfg(test)]
        self.rgba_snapshot_bytes
            .fetch_add(snapshot.byte_len(), std::sync::atomic::Ordering::Relaxed);
        snapshot
    }

    #[cfg(test)]
    pub(super) fn charge_sidecar_snapshot(&self, bytes: usize) {
        self.sidecar_snapshot_bytes
            .fetch_add(bytes, std::sync::atomic::Ordering::Relaxed);
    }
}

#[cfg(test)]
#[path = "region_snapshot_tests.rs"]
mod tests;
