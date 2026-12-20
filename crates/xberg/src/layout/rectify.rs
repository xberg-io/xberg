//! Optional page rectification from PP-DocLayout-V4's predicted deformation.
//!
//! The deformation model predicts `(roll_deg, quadrant_conf, shear_deg, kx, ky)`
//! on the square network input. `plan_page_correction` decides whether the fine
//! deformation is significant enough to resample with a page homography, or
//! whether the page only needs a lossless quarter turn. The geometry follows
//! PaddleX's `page_rectify` / `rectify_shape_crop` conventions.

use image::{Rgb, RgbImage};

use crate::layout::types::{BBox, PageDeformation, Point2D};

type Matrix3 = [[f64; 3]; 3];

const DEFAULT_CONF_THRESH: f64 = 0.9;
const DEFAULT_MIN_ROLL: f64 = 2.0;
const DEFAULT_MIN_SHEAR: f64 = 2.0;
const DEFAULT_MIN_KEYSTONE: f64 = 2.0;
const MAX_TILT: f64 = 1.5;
const MIN_DENOM: f64 = 0.15;
const MAX_SCALE: f64 = 4.0;
const MIN_CROP_SIDE: i64 = 2;
const ZERO_TOLERANCE: f64 = 1e-12;
const WHITE: Rgb<u8> = Rgb([255, 255, 255]);

/// Decided per-page correction shared by every region crop on that page.
#[derive(Debug, Clone)]
pub(crate) struct PageCorrection {
    kind: CorrectionKind,
}

#[derive(Debug, Clone)]
enum CorrectionKind {
    Homography(Matrix3),
    Rotate(u8),
}

/// Decide how to correct one page from its predicted deformation.
///
/// Returns `None` when the prediction is uncertain, non-finite, or too small
/// to be worth resampling; otherwise returns either a full page homography or
/// an exact counter-clockwise quarter turn (a lossless pixel permutation).
pub(crate) fn plan_page_correction(width: u32, height: u32, deformation: &PageDeformation) -> Option<PageCorrection> {
    if width == 0 || height == 0 {
        return None;
    }
    let roll = f64::from(deformation.roll_degrees);
    let confidence = f64::from(deformation.quadrant_confidence);
    let shear = f64::from(deformation.shear_degrees);
    let keystone_x = f64::from(deformation.keystone_x);
    let keystone_y = f64::from(deformation.keystone_y);
    if ![roll, confidence, shear, keystone_x, keystone_y]
        .iter()
        .all(|value| value.is_finite())
    {
        return None;
    }
    if confidence < DEFAULT_CONF_THRESH {
        return None;
    }

    let quarter_turns = (roll / 90.0).round_ties_even() as i32;
    let quadrant = quarter_turns.rem_euclid(4);
    let residual = roll - 90.0 * f64::from(quarter_turns);
    let significant = residual.abs() >= DEFAULT_MIN_ROLL
        || shear.abs() >= DEFAULT_MIN_SHEAR
        || keystone_degrees(width, height, keystone_x, keystone_y) >= DEFAULT_MIN_KEYSTONE;
    let warp = WarpGeometry {
        roll,
        shear,
        keystone_x,
        keystone_y,
    };
    if significant && let Some(homography) = build_page_homography(width, height, &warp, 0.0, 0.0) {
        return Some(PageCorrection {
            kind: CorrectionKind::Homography(homography),
        });
    }
    if quadrant != 0 {
        let rotation = ((4 - quadrant) % 4) as u8;
        return Some(PageCorrection {
            kind: CorrectionKind::Rotate(rotation),
        });
    }
    None
}

/// Crop one image-route region, applying the page correction when it is valid.
///
/// Returns `None` when the corrected region degenerates; callers then fall
/// back to the plain axis-aligned crop.
pub(crate) fn rectified_region_crop(
    rgb: &RgbImage,
    bbox: &BBox,
    quad: Option<&[Point2D]>,
    correction: &PageCorrection,
) -> Option<RgbImage> {
    if rgb.width() == 0 || rgb.height() == 0 {
        return None;
    }
    match &correction.kind {
        CorrectionKind::Rotate(rotation) => rotate_bbox_crop(rgb, bbox, quad, *rotation),
        CorrectionKind::Homography(homography) => {
            let shape = region_shape(bbox, quad)?;
            rectify_shape_crop(rgb, &shape, homography)
        }
    }
}

fn rotate_bbox_crop(rgb: &RgbImage, bbox: &BBox, quad: Option<&[Point2D]>, rotation: u8) -> Option<RgbImage> {
    if ![bbox.x1, bbox.y1, bbox.x2, bbox.y2]
        .iter()
        .all(|value| value.is_finite())
    {
        return None;
    }
    let (x, y, width, height) = bbox.clamp_to_image(rgb.width(), rgb.height())?;
    let mut crop = image::imageops::crop_imm(rgb, x, y, width, height).to_image();
    if let Some(points) = quad.filter(|points| points.len() == 4)
        && points.iter().all(|point| point.x.is_finite() && point.y.is_finite())
    {
        let polygon: Vec<(f64, f64)> = points
            .iter()
            .map(|point| (f64::from(point.x) - f64::from(x), f64::from(point.y) - f64::from(y)))
            .collect();
        whiten_outside_polygon(&mut crop, &polygon);
    }
    Some(rotate_counter_clockwise(crop, rotation))
}

fn whiten_outside_polygon(image: &mut RgbImage, polygon: &[(f64, f64)]) {
    for y in 0..image.height() {
        for x in 0..image.width() {
            if !point_in_polygon(f64::from(x), f64::from(y), polygon) {
                image.put_pixel(x, y, WHITE);
            }
        }
    }
}

fn rotate_counter_clockwise(image: RgbImage, turns: u8) -> RgbImage {
    match turns % 4 {
        1 => image::imageops::rotate270(&image),
        2 => image::imageops::rotate180(&image),
        3 => image::imageops::rotate90(&image),
        _ => image,
    }
}

fn region_shape(bbox: &BBox, quad: Option<&[Point2D]>) -> Option<Vec<(f64, f64)>> {
    if let Some(points) = quad.filter(|points| points.len() == 4)
        && points.iter().all(|point| point.x.is_finite() && point.y.is_finite())
    {
        return Some(
            points
                .iter()
                .map(|point| (f64::from(point.x), f64::from(point.y)))
                .collect(),
        );
    }
    if ![bbox.x1, bbox.y1, bbox.x2, bbox.y2]
        .iter()
        .all(|value| value.is_finite())
    {
        return None;
    }
    Some(vec![
        (f64::from(bbox.x1), f64::from(bbox.y1)),
        (f64::from(bbox.x2), f64::from(bbox.y1)),
        (f64::from(bbox.x2), f64::from(bbox.y2)),
        (f64::from(bbox.x1), f64::from(bbox.y2)),
    ])
}

fn keystone_degrees(width: u32, height: u32, keystone_x: f64, keystone_y: f64) -> f64 {
    let width = f64::from(width);
    let height = f64::from(height);
    if width <= 0.0 || height <= 0.0 {
        return 0.0;
    }
    let horizontal = (keystone_x.abs() * height / (2.0 * width)).atan().to_degrees();
    let vertical = (keystone_y.abs() * width / (2.0 * height)).atan().to_degrees();
    horizontal.max(vertical)
}

#[derive(Debug, Clone, Copy)]
struct WarpGeometry {
    roll: f64,
    shear: f64,
    keystone_x: f64,
    keystone_y: f64,
}

fn build_page_homography(
    width: u32,
    height: u32,
    warp: &WarpGeometry,
    min_roll: f64,
    min_shear: f64,
) -> Option<Matrix3> {
    let width = f64::from(width);
    let height = f64::from(height);
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    let side = width.max(height);
    let mut matrix = matrix_identity();
    let tilt = warp.keystone_x.abs().max(warp.keystone_y.abs());
    if tilt <= MAX_TILT {
        matrix = projective(warp.keystone_x, warp.keystone_y, side);
    }
    if warp.roll.abs() >= min_roll {
        matrix = matrix_mul(&rotation_matrix(warp.roll), &matrix);
    }
    if warp.shear.abs() >= min_shear {
        matrix = matrix_mul(&shear_matrix(warp.shear), &matrix);
    }
    if matrix_is_identity(&matrix) {
        return None;
    }

    let odd_quadrant = ((warp.roll / 90.0).round_ties_even() as i64).rem_euclid(2) == 1;
    let (out_width, out_height) = if odd_quadrant { (height, width) } else { (width, height) };
    let squash_in = [[side / width, 0.0, 0.0], [0.0, side / height, 0.0], [0.0, 0.0, 1.0]];
    let squash_out_inverse = [
        [out_width / side, 0.0, 0.0],
        [0.0, out_height / side, 0.0],
        [0.0, 0.0, 1.0],
    ];
    let center = translation_matrix(-side / 2.0, -side / 2.0);
    let center_inverse = translation_matrix(side / 2.0, side / 2.0);
    let inner = matrix_mul(&center, &squash_in);
    let outer = matrix_mul(&matrix, &inner);
    let shifted = matrix_mul(&center_inverse, &outer);
    Some(matrix_mul(&squash_out_inverse, &shifted))
}

fn projective(keystone_x: f64, keystone_y: f64, side: f64) -> Matrix3 {
    let half = 0.5 * (keystone_x.abs() + keystone_y.abs());
    let (keystone_x, keystone_y) = if 1.0 - half < MIN_DENOM && half > ZERO_TOLERANCE {
        let scale = (1.0 - MIN_DENOM) / half;
        (keystone_x * scale, keystone_y * scale)
    } else {
        (keystone_x, keystone_y)
    };
    let mut matrix = matrix_identity();
    matrix[2][0] = keystone_x / side;
    matrix[2][1] = keystone_y / side;
    matrix
}

fn rotation_matrix(degrees: f64) -> Matrix3 {
    let radians = degrees.to_radians();
    let (sin, cos) = radians.sin_cos();
    [[cos, -sin, 0.0], [sin, cos, 0.0], [0.0, 0.0, 1.0]]
}

fn shear_matrix(degrees: f64) -> Matrix3 {
    [[1.0, degrees.to_radians().tan(), 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
}

fn matrix_identity() -> Matrix3 {
    [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]
}

fn translation_matrix(x: f64, y: f64) -> Matrix3 {
    [[1.0, 0.0, x], [0.0, 1.0, y], [0.0, 0.0, 1.0]]
}

fn matrix_mul(left: &Matrix3, right: &Matrix3) -> Matrix3 {
    let mut result = [[0.0; 3]; 3];
    for (row, result_row) in result.iter_mut().enumerate() {
        for (column, cell) in result_row.iter_mut().enumerate() {
            *cell = (0..3).map(|index| left[row][index] * right[index][column]).sum();
        }
    }
    result
}

fn matrix_is_identity(matrix: &Matrix3) -> bool {
    for (row, values) in matrix.iter().enumerate() {
        for (column, &value) in values.iter().enumerate() {
            let target = if row == column { 1.0 } else { 0.0 };
            if (value - target).abs() > 1e-8 + 1e-5 * target.abs() {
                return false;
            }
        }
    }
    true
}

fn matrix_inverse(matrix: &Matrix3) -> Option<Matrix3> {
    let a = matrix[0][0];
    let b = matrix[0][1];
    let c = matrix[0][2];
    let d = matrix[1][0];
    let e = matrix[1][1];
    let f = matrix[1][2];
    let g = matrix[2][0];
    let h = matrix[2][1];
    let i = matrix[2][2];
    let determinant = a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g);
    if !determinant.is_finite() || determinant.abs() < 1e-18 {
        return None;
    }
    let inverse = [
        [e * i - f * h, c * h - b * i, b * f - c * e],
        [f * g - d * i, a * i - c * g, c * d - a * f],
        [d * h - e * g, b * g - a * h, a * e - b * d],
    ];
    Some(inverse.map(|row| row.map(|value| value / determinant)))
}

fn project(matrix: &Matrix3, x: f64, y: f64) -> Option<(f64, f64)> {
    let homogeneous = matrix[2][0] * x + matrix[2][1] * y + matrix[2][2];
    if !homogeneous.is_finite() || homogeneous.abs() < 1e-12 {
        return None;
    }
    let projected_x = (matrix[0][0] * x + matrix[0][1] * y + matrix[0][2]) / homogeneous;
    let projected_y = (matrix[1][0] * x + matrix[1][1] * y + matrix[1][2]) / homogeneous;
    (projected_x.is_finite() && projected_y.is_finite()).then_some((projected_x, projected_y))
}

fn polygon_area(points: &[(f64, f64)]) -> f64 {
    let mut area = 0.0;
    for (index, &(x1, y1)) in points.iter().enumerate() {
        let &(x2, y2) = &points[(index + 1) % points.len()];
        area += x1 * y2 - x2 * y1;
    }
    area / 2.0
}

fn extents(points: &[(f64, f64)]) -> (f64, f64) {
    let min_x = points.iter().map(|point| point.0).fold(f64::INFINITY, f64::min);
    let max_x = points.iter().map(|point| point.0).fold(f64::NEG_INFINITY, f64::max);
    let min_y = points.iter().map(|point| point.1).fold(f64::INFINITY, f64::min);
    let max_y = points.iter().map(|point| point.1).fold(f64::NEG_INFINITY, f64::max);
    (max_x - min_x, max_y - min_y)
}

fn sorted_pair(first: f64, second: f64) -> [f64; 2] {
    if first <= second {
        [first, second]
    } else {
        [second, first]
    }
}

fn rectify_shape_crop(rgb: &RgbImage, shape: &[(f64, f64)], homography: &Matrix3) -> Option<RgbImage> {
    let mut warped = Vec::with_capacity(shape.len());
    for &(x, y) in shape {
        warped.push(project(homography, x, y)?);
    }
    let source_area = polygon_area(shape).abs();
    let warped_area = polygon_area(&warped).abs();
    let mut scale = if source_area > 0.0 && warped_area > 0.0 {
        (source_area / warped_area).sqrt()
    } else {
        1.0
    };
    if !scale.is_finite() || scale <= 0.0 {
        return None;
    }

    let source_extents = extents(shape);
    let warped_extents = extents(&warped);
    let source_sides = sorted_pair(source_extents.0.max(1.0), source_extents.1.max(1.0));
    let warped_sides = sorted_pair(warped_extents.0 * scale, warped_extents.1 * scale);
    let grow = (warped_sides[0] / source_sides[0]).max(warped_sides[1] / source_sides[1]);
    if !grow.is_finite() {
        return None;
    }
    if grow > MAX_SCALE {
        scale *= MAX_SCALE / grow;
    }

    for point in &mut warped {
        point.0 *= scale;
        point.1 *= scale;
    }
    let top_left = warped
        .iter()
        .copied()
        .reduce(|left, right| (left.0.min(right.0), left.1.min(right.1)))?;
    let bottom_right = warped
        .iter()
        .copied()
        .reduce(|left, right| (left.0.max(right.0), left.1.max(right.1)))?;
    let width = ((bottom_right.0 - top_left.0).round_ties_even()) as i64;
    let height = ((bottom_right.1 - top_left.1).round_ties_even()) as i64;
    if width < MIN_CROP_SIDE || height < MIN_CROP_SIDE {
        return None;
    }
    let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);

    let scale_matrix = [[scale, 0.0, 0.0], [0.0, scale, 0.0], [0.0, 0.0, 1.0]];
    let transformed = matrix_mul(&scale_matrix, homography);
    let matrix = matrix_mul(&translation_matrix(-top_left.0, -top_left.1), &transformed);
    let inverse = matrix_inverse(&matrix)?;
    let mut polygon = Vec::with_capacity(shape.len());
    for &(x, y) in shape {
        polygon.push(project(&matrix, x, y)?);
    }
    Some(render_rectified(rgb, width, height, &inverse, &polygon))
}

fn render_rectified(source: &RgbImage, width: u32, height: u32, inverse: &Matrix3, polygon: &[(f64, f64)]) -> RgbImage {
    let mut crop = RgbImage::from_pixel(width, height, WHITE);
    for y in 0..height {
        for x in 0..width {
            let destination_x = f64::from(x);
            let destination_y = f64::from(y);
            if !point_in_polygon(destination_x, destination_y, polygon) {
                continue;
            }
            let Some((source_x, source_y)) = project(inverse, destination_x, destination_y) else {
                continue;
            };
            if source_x < -1.0
                || source_y < -1.0
                || source_x > f64::from(source.width())
                || source_y > f64::from(source.height())
            {
                continue;
            }
            crop.put_pixel(x, y, sample_bilinear(source, source_x, source_y));
        }
    }
    crop
}

fn point_in_polygon(x: f64, y: f64, polygon: &[(f64, f64)]) -> bool {
    let mut inside = false;
    let count = polygon.len();
    for index in 0..count {
        let (x1, y1) = polygon[index];
        let (x2, y2) = polygon[(index + count - 1) % count];
        if ((y1 > y) != (y2 > y)) && x < (x2 - x1) * (y - y1) / (y2 - y1) + x1 {
            inside = !inside;
        }
    }
    inside
}

fn sample_bilinear(source: &RgbImage, x: f64, y: f64) -> Rgb<u8> {
    let x0 = x.floor();
    let y0 = y.floor();
    let fractional_x = x - x0;
    let fractional_y = y - y0;
    let mut channels = [0u8; 3];
    for (channel, value) in channels.iter_mut().enumerate() {
        let top_left = pixel_channel(source, x0 as i64, y0 as i64, channel);
        let top_right = pixel_channel(source, x0 as i64 + 1, y0 as i64, channel);
        let bottom_left = pixel_channel(source, x0 as i64, y0 as i64 + 1, channel);
        let bottom_right = pixel_channel(source, x0 as i64 + 1, y0 as i64 + 1, channel);
        let top = top_left * (1.0 - fractional_x) + top_right * fractional_x;
        let bottom = bottom_left * (1.0 - fractional_x) + bottom_right * fractional_x;
        let interpolated = top * (1.0 - fractional_y) + bottom * fractional_y;
        *value = interpolated.round().clamp(0.0, 255.0) as u8;
    }
    Rgb(channels)
}

fn pixel_channel(source: &RgbImage, x: i64, y: i64, channel: usize) -> f64 {
    if x < 0 || y < 0 || x >= i64::from(source.width()) || y >= i64::from(source.height()) {
        return 255.0;
    }
    f64::from(source.get_pixel(x as u32, y as u32).0[channel])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deformation(roll: f32, confidence: f32, shear: f32, keystone_x: f32, keystone_y: f32) -> PageDeformation {
        PageDeformation {
            roll_degrees: roll,
            quadrant_confidence: confidence,
            shear_degrees: shear,
            keystone_x,
            keystone_y,
        }
    }

    #[test]
    fn plan_gates_on_confidence_significance_and_finiteness() {
        assert!(plan_page_correction(800, 600, &deformation(90.4, 0.89, 0.0, 0.0, 0.0)).is_none());
        assert!(plan_page_correction(800, 600, &deformation(0.8, 1.0, 0.0, 0.0, 0.0)).is_none());
        assert!(plan_page_correction(800, 600, &deformation(0.0, 1.0, 0.0, 0.0, 0.0)).is_none());
        for bad in [
            deformation(f32::NAN, 1.0, 0.0, 0.0, 0.0),
            deformation(90.0, f32::INFINITY, 0.0, 0.0, 0.0),
            deformation(3.0, 1.0, 0.0, f32::NAN, 0.0),
        ] {
            assert!(plan_page_correction(800, 600, &bad).is_none());
        }
    }

    #[test]
    fn quarter_turns_select_exact_rotation_and_fine_deformation_selects_homography() {
        let turn = plan_page_correction(800, 600, &deformation(90.4, 1.0, 0.35, 0.0, 0.0)).expect("quarter turn");
        assert!(matches!(turn.kind, CorrectionKind::Rotate(3)));
        let half = plan_page_correction(800, 600, &deformation(180.0, 1.0, 0.0, 0.0, 0.0)).expect("half turn");
        assert!(matches!(half.kind, CorrectionKind::Rotate(2)));

        let tilted = plan_page_correction(800, 600, &deformation(3.0, 1.0, 0.0, 0.0, 0.0)).expect("significant roll");
        assert!(matches!(tilted.kind, CorrectionKind::Homography(_)));
        let sheared = plan_page_correction(800, 600, &deformation(0.0, 1.0, 5.0, 0.0, 0.0)).expect("significant shear");
        assert!(matches!(sheared.kind, CorrectionKind::Homography(_)));
        let keystoned =
            plan_page_correction(800, 600, &deformation(0.0, 1.0, 0.0, 0.2, 0.0)).expect("significant keystone");
        assert!(matches!(keystoned.kind, CorrectionKind::Homography(_)));
    }

    #[test]
    fn quarter_turn_crop_is_lossless_and_dimensions_swap() {
        let source = RgbImage::from_fn(4, 2, |x, y| Rgb([(x * 30) as u8, (y * 80) as u8, 7]));
        let correction = plan_page_correction(4, 2, &deformation(90.0, 1.0, 0.0, 0.0, 0.0)).expect("turn");
        let crop =
            rectified_region_crop(&source, &BBox::new(0.0, 0.0, 4.0, 2.0), None, &correction).expect("rotated crop");
        assert_eq!(crop.dimensions(), (2, 4));
        // rotate90 clockwise sends original top-left to the top-right corner.
        assert_eq!(crop.get_pixel(1, 0), &Rgb([0, 0, 7]));
        assert_eq!(crop.get_pixel(1, 3), &Rgb([90, 0, 7]));
        assert_eq!(crop.get_pixel(0, 0), &Rgb([0, 80, 7]));
    }

    #[test]
    fn quarter_turn_crop_masks_outside_quad_before_rotating() {
        let source = RgbImage::from_pixel(4, 2, Rgb([10, 20, 30]));
        let correction = plan_page_correction(4, 2, &deformation(90.0, 1.0, 0.0, 0.0, 0.0)).expect("turn");
        let quad = [
            Point2D { x: 0.5, y: 0.0 },
            Point2D { x: 2.5, y: 0.0 },
            Point2D { x: 2.5, y: 2.0 },
            Point2D { x: 0.5, y: 2.0 },
        ];
        let crop = rectified_region_crop(&source, &BBox::new(0.0, 0.0, 4.0, 2.0), Some(&quad), &correction)
            .expect("rotated quad crop");
        assert_eq!(crop.dimensions(), (2, 4));
        // Original columns 0 and 3 are outside the quad; after a clockwise turn they become outer rows.
        assert_eq!(crop.get_pixel(0, 0), &WHITE);
        assert_eq!(crop.get_pixel(1, 0), &WHITE);
        assert_eq!(crop.get_pixel(0, 3), &WHITE);
        assert_eq!(crop.get_pixel(1, 3), &WHITE);
        assert_eq!(crop.get_pixel(1, 1), &Rgb([10, 20, 30]));
        assert_eq!(crop.get_pixel(1, 2), &Rgb([10, 20, 30]));
    }

    #[test]
    fn homography_crop_rectifies_region_and_rejects_degenerate_regions() {
        let source = RgbImage::from_fn(160, 120, |_, _| Rgb([100, 150, 200]));
        let correction =
            plan_page_correction(160, 120, &deformation(6.0, 1.0, 0.0, 0.0, 0.0)).expect("homography correction");
        let crop = rectified_region_crop(&source, &BBox::new(40.0, 30.0, 120.0, 90.0), None, &correction)
            .expect("rectified crop");
        assert!(crop.width() > 2 && crop.height() > 2);
        assert!(crop.pixels().any(|pixel| pixel.0 != [255, 255, 255]));
        assert!(crop.pixels().any(|pixel| pixel.0 == [255, 255, 255]));

        let tiny = rectified_region_crop(&source, &BBox::new(10.0, 10.0, 11.0, 11.0), None, &correction);
        assert!(tiny.is_none(), "degenerate rectified crop falls back");
        let empty_rotation = plan_page_correction(160, 120, &deformation(90.0, 1.0, 0.0, 0.0, 0.0)).expect("turn");
        assert!(rectified_region_crop(&source, &BBox::new(0.0, 0.0, 0.0, 0.0), None, &empty_rotation).is_none());
    }

    #[test]
    fn quad_shape_takes_precedence_over_bbox_corners() {
        let source = RgbImage::from_fn(200, 200, |_, _| Rgb([30, 60, 90]));
        let correction =
            plan_page_correction(200, 200, &deformation(5.0, 1.0, 0.0, 0.0, 0.0)).expect("homography correction");
        let quad = [
            Point2D { x: 40.0, y: 50.0 },
            Point2D { x: 120.0, y: 50.0 },
            Point2D { x: 120.0, y: 110.0 },
            Point2D { x: 40.0, y: 110.0 },
        ];
        let from_quad = rectified_region_crop(&source, &BBox::new(0.0, 0.0, 200.0, 200.0), Some(&quad), &correction)
            .expect("quad crop");
        assert!(from_quad.width() < 100 && from_quad.height() < 80);
    }
}
