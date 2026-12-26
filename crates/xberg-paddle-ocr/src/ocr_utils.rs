use std::borrow::Cow;

use crate::{
    ocr_error::OcrError,
    ocr_result::{Point, TextBox},
};
use image::imageops;
use imageproc::geometric_transformations::{Interpolation, Projection};
use ndarray::{Array, Array4};

const VERTICAL_TEXT_ASPECT_RATIO: f32 = 1.5;

pub struct OcrUtils;

impl OcrUtils {
    /// Normalize image pixels and transpose from HWC (row-major RGB) to CHW tensor format.
    ///
    /// Formula per pixel: `output[ch] = pixel[ch] * norm[ch] - mean[ch] * norm[ch]`
    ///
    /// This is a hot path called once per page. Key optimizations:
    /// - Pre-computes `mean * norm` constants (avoids repeated multiply)
    /// - Writes each channel plane contiguously via `as_slice_mut()`, enabling
    ///   LLVM auto-vectorization (NEON on ARM64, SSE/AVX on x86-64). The previous
    ///   approach used `tensor[[0, ch, r, c]]` which scattered writes across planes
    ///   and prevented any vectorization.
    pub(crate) fn substract_mean_normalize(
        img_src: &image::RgbImage,
        mean_vals: &[f32],
        norm_vals: &[f32],
    ) -> Array4<f32> {
        let cols = img_src.width() as usize;
        let rows = img_src.height() as usize;
        let pixel_count = rows * cols;

        let mut input_tensor = Array::zeros((1, 3, rows, cols));

        let adjusted = [
            mean_vals[0] * norm_vals[0],
            mean_vals[1] * norm_vals[1],
            mean_vals[2] * norm_vals[2],
        ];

        let raw = img_src.as_raw();

        for ch in 0..3 {
            let norm = norm_vals[ch];
            let adj = adjusted[ch];
            let plane = input_tensor
                .slice_mut(ndarray::s![0, ch, .., ..])
                .into_shape_with_order(pixel_count)
                .expect("contiguous plane slice");
            let plane_slice = plane.into_slice().expect("contiguous memory");

            for (i, out) in plane_slice.iter_mut().enumerate() {
                *out = raw[i * 3 + ch] as f32 * norm - adj;
            }
        }

        input_tensor
    }

    /// Add white padding around the image, or borrow it unchanged when padding=0.
    /// Returns Cow to avoid cloning the image in the common no-padding case.
    pub fn make_padding<'a>(img_src: &'a image::RgbImage, padding: u32) -> Result<Cow<'a, image::RgbImage>, OcrError> {
        if padding == 0 {
            return Ok(Cow::Borrowed(img_src));
        }

        let width = img_src.width();
        let height = img_src.height();

        let mut padding_src = image::RgbImage::new(width + 2 * padding, height + 2 * padding);
        imageproc::drawing::draw_filled_rect_mut(
            &mut padding_src,
            imageproc::rect::Rect::at(0, 0).of_size(width + 2 * padding, height + 2 * padding),
            image::Rgb([255, 255, 255]),
        );

        image::imageops::replace(&mut padding_src, img_src, padding as i64, padding as i64);

        Ok(Cow::Owned(padding_src))
    }

    pub fn get_part_images(img_src: &image::RgbImage, text_boxes: &[TextBox]) -> Vec<image::RgbImage> {
        text_boxes
            .iter()
            .map(|text_box| Self::get_rotate_crop_image(img_src, &text_box.points))
            .collect()
    }

    pub fn get_rotate_crop_image(img_src: &image::RgbImage, box_points: &[Point]) -> image::RgbImage {
        let Some((projection, width, height)) = Self::crop_plan(box_points) else {
            return Self::bounding_crop(img_src, box_points);
        };

        let mut part_img = image::RgbImage::new(width, height);
        imageproc::geometric_transformations::warp_into(
            img_src,
            projection,
            Interpolation::Bicubic,
            imageproc::geometric_transformations::Border::Replicate,
            &mut part_img,
        );

        if Self::is_vertical(width, height) {
            let mut rotated = image::RgbImage::new(part_img.height(), part_img.width());

            for (x, y, pixel) in part_img.enumerate_pixels() {
                rotated.put_pixel(y, part_img.width() - 1 - x, *pixel);
            }

            rotated
        } else {
            part_img
        }
    }

    /// Dimensions [`Self::get_rotate_crop_image`] returns, without copying any pixels.
    pub(crate) fn crop_dimensions(img_src: &image::RgbImage, box_points: &[Point]) -> (u32, u32) {
        match Self::crop_plan(box_points) {
            Some((_, width, height)) if Self::is_vertical(width, height) => (height, width),
            Some((_, width, height)) => (width, height),
            None => {
                let (_, _, width, height) = Self::bounding_rect(img_src, box_points);
                (width, height)
            }
        }
    }

    fn is_vertical(width: u32, height: u32) -> bool {
        height as f32 / width as f32 >= VERTICAL_TEXT_ASPECT_RATIO
    }

    /// The perspective correction for a quadrilateral and the size it warps to, or `None` when
    /// the region has to be cut out by its bounding rectangle instead.
    fn crop_plan(box_points: &[Point]) -> Option<(Projection, u32, u32)> {
        if box_points.len() < 4 {
            return None;
        }

        let edge_length = |first: Point, second: Point| {
            let dx = first.x as f32 - second.x as f32;
            let dy = first.y as f32 - second.y as f32;
            (dx * dx + dy * dy).sqrt()
        };
        let width = edge_length(box_points[0], box_points[1]).max(edge_length(box_points[2], box_points[3])) as u32;
        let height = edge_length(box_points[0], box_points[3]).max(edge_length(box_points[1], box_points[2])) as u32;

        if width == 0 || height == 0 {
            return None;
        }

        let src_points = [
            (box_points[0].x as f32, box_points[0].y as f32),
            (box_points[1].x as f32, box_points[1].y as f32),
            (box_points[2].x as f32, box_points[2].y as f32),
            (box_points[3].x as f32, box_points[3].y as f32),
        ];

        let dst_points = [
            (0.0, 0.0),
            (width as f32, 0.0),
            (width as f32, height as f32),
            (0.0, height as f32),
        ];

        Projection::from_control_points(src_points, dst_points).map(|projection| (projection, width, height))
    }

    /// `(left, top, width, height)` of the points' bounding rectangle, clipped to the image.
    fn bounding_rect(img_src: &image::RgbImage, points: &[Point]) -> (u32, u32, u32, u32) {
        let Some(first) = points.first() else {
            return (0, 0, 0, 0);
        };
        let (min_x, min_y, max_x, max_y) = points.iter().skip(1).fold(
            (first.x, first.y, first.x, first.y),
            |(min_x, min_y, max_x, max_y), point| {
                (
                    min_x.min(point.x),
                    min_y.min(point.y),
                    max_x.max(point.x),
                    max_y.max(point.y),
                )
            },
        );
        let left = min_x.min(img_src.width());
        let top = min_y.min(img_src.height());
        let width = max_x.min(img_src.width()).saturating_sub(left);
        let height = max_y.min(img_src.height()).saturating_sub(top);
        (left, top, width, height)
    }

    fn bounding_crop(img_src: &image::RgbImage, points: &[Point]) -> image::RgbImage {
        let (left, top, width, height) = Self::bounding_rect(img_src, points);
        imageops::crop_imm(img_src, left, top, width, height).to_image()
    }

    pub fn mat_rotate_clock_wise_180(src: &mut image::RgbImage) {
        imageops::rotate180_in_place(src);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crop_dimensions_match_the_crop_for_every_kind_of_region() {
        let source = image::RgbImage::new(40, 40);
        let quad = |points: [(u32, u32); 4]| points.map(|(x, y)| Point { x, y }).to_vec();
        let regions = [
            (quad([(2, 2), (30, 2), (30, 12), (2, 12)]), (28, 10)),
            (quad([(2, 2), (12, 2), (12, 32), (2, 32)]), (30, 10)),
            (quad([(5, 5), (5, 5), (5, 5), (5, 5)]), (0, 0)),
            (vec![Point { x: 1, y: 2 }, Point { x: 11, y: 8 }], (10, 6)),
            (Vec::new(), (0, 0)),
        ];

        for (points, expected) in regions {
            assert_eq!(OcrUtils::crop_dimensions(&source, &points), expected, "{points:?}");
            assert_eq!(OcrUtils::get_rotate_crop_image(&source, &points).dimensions(), expected);
        }
    }

    #[test]
    fn test_rotate_crop_uses_longest_opposing_edges() {
        let source = image::RgbImage::from_pixel(20, 20, image::Rgb([32, 64, 96]));
        let points = [
            Point { x: 2, y: 2 },
            Point { x: 12, y: 2 },
            Point { x: 16, y: 14 },
            Point { x: 2, y: 12 },
        ];

        let crop = OcrUtils::get_rotate_crop_image(&source, &points);

        assert_eq!(crop.dimensions(), (14, 12));
    }

    #[test]
    fn test_rotate_crop_replicates_source_at_warp_boundary() {
        let source = image::RgbImage::from_pixel(10, 10, image::Rgb([32, 64, 96]));
        let points = [
            Point { x: 0, y: 0 },
            Point { x: 9, y: 0 },
            Point { x: 9, y: 9 },
            Point { x: 0, y: 9 },
        ];

        let crop = OcrUtils::get_rotate_crop_image(&source, &points);

        assert!(crop.pixels().all(|pixel| *pixel == image::Rgb([32, 64, 96])));
    }

    #[test]
    fn test_rotate_crop_does_not_rotate_below_vertical_threshold() {
        let source = image::RgbImage::from_pixel(8, 8, image::Rgb([32, 64, 96]));
        let points = [
            Point { x: 0, y: 0 },
            Point { x: 3, y: 0 },
            Point { x: 3, y: 4 },
            Point { x: 0, y: 4 },
        ];

        let crop = OcrUtils::get_rotate_crop_image(&source, &points);

        assert_eq!(crop.dimensions(), (3, 4));
    }
}
