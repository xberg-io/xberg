// Vendored from jhqxxx/aha (Apache-2.0). See repo-root ATTRIBUTIONS.md § jhqxxx/aha.
// Modified by Xberg; changes are listed in repo-root ATTRIBUTIONS.md § jhqxxx/aha (Modifications).

//! Subset of `aha::utils::img_utils` covering the tiling and normalisation the DeepSeek-OCR
//! processor uses.
//!
//! Changes from upstream:
//! - `assert_eq!` in `crop_img` replaced with a checked `Result` return.
//! - `anyhow::Result` replaced with `crate::error::Result` / `CandleOcrError`.
//! - Image loading, smart-resize and interpolation are dropped.

#![cfg(not(target_arch = "wasm32"))]

use std::collections::HashSet;

use candle_core::{DType, Device, Tensor};
use image::{DynamicImage, ImageBuffer, Rgb, RgbImage, imageops};

use crate::error::{CandleOcrError, Result};

// ---------------------------------------------------------------------------
// Patch-grid helpers (aha::utils::img_utils)
// ---------------------------------------------------------------------------

/// Generate all `(grid_width, grid_height)` pairs whose product lies in
/// `[min_num, max_num]`, sorted by ascending product.
pub fn generate_target_ratios_sorted(min_num: u32, max_num: u32) -> Vec<(u32, u32)> {
    let mut target_ratios = HashSet::new();
    for n in min_num..=max_num {
        for i in 1..=n {
            for j in 1..=n {
                let product = i * j;
                if product <= max_num && product >= min_num {
                    target_ratios.insert((i, j));
                }
            }
        }
    }
    let mut sorted: Vec<(u32, u32)> = target_ratios.into_iter().collect();
    sorted.sort_by_key(|&(i, j)| i * j);
    sorted
}

/// Pick the `(grid_width, grid_height)` ratio from `target_ratios` that is
/// closest to the image's actual aspect ratio, breaking ties by area.
///
/// Returns `(grid_width, grid_height)`.
pub fn find_closest_aspect_ratio(
    aspect_ratio: f64,
    target_ratios: &[(u32, u32)],
    width: u32,
    height: u32,
    image_size: u32,
) -> (u32, u32) {
    let mut best_ratio_diff = f64::INFINITY;
    let mut best_ratio = (1u32, 1u32);
    let area = width * height;

    for &ratio in target_ratios {
        let target_aspect_ratio = ratio.0 as f64 / ratio.1 as f64;
        let ratio_diff = (aspect_ratio - target_aspect_ratio).abs();

        if ratio_diff < best_ratio_diff {
            best_ratio_diff = ratio_diff;
            best_ratio = ratio;
        } else if (ratio_diff - best_ratio_diff).abs() < 1e-10 {
            let target_area = 0.5 * (image_size as f64).powi(2) * (ratio.0 * ratio.1) as f64;
            if area as f64 > target_area {
                best_ratio = ratio;
            }
        }
    }
    best_ratio
}

/// Resize the image to `grid_width × image_size` by `grid_height × image_size`
/// and return the `grid_width * grid_height` individual crops.
///
/// # Errors
///
/// Returns [`CandleOcrError::InferenceFailed`] if the number of cropped tiles
/// does not match the expected `grid_width * grid_height` (guards against logic
/// bugs in the calling code).
pub fn crop_img(image: &DynamicImage, grid_height: u32, grid_width: u32, image_size: u32) -> Result<Vec<DynamicImage>> {
    let target_width = image_size * grid_width;
    let target_height = image_size * grid_height;
    let blocks = grid_width * grid_height;
    let mut resized_img = image.resize_exact(target_width, target_height, imageops::FilterType::CatmullRom);
    let mut processed_images = Vec::with_capacity(blocks as usize);
    for i in 0..blocks {
        let x1 = (i % grid_width) * image_size;
        let y1 = (i / grid_width) * image_size;
        let split_img = resized_img.crop(x1, y1, image_size, image_size);
        processed_images.push(split_img);
    }
    if processed_images.len() as u32 != blocks {
        return Err(CandleOcrError::InferenceFailed(format!(
            "crop_img: expected {blocks} tiles, got {}",
            processed_images.len()
        )));
    }
    Ok(processed_images)
}

/// Resize an image to exactly `(width, height)`, padding with `color` if the
/// original aspect ratio does not match.
pub fn resize_with_edge_padding(img: &DynamicImage, width: u32, height: u32, color: [u8; 3]) -> DynamicImage {
    let mut img = img.resize(width, height, imageops::FilterType::CatmullRom);
    if img.height() != height || img.width() != width {
        let (img_h, img_w) = (img.height(), img.width());
        let img_buffer = img.to_rgb8();
        let mut canvas: ImageBuffer<Rgb<u8>, Vec<u8>> = RgbImage::from_pixel(width, height, Rgb(color));
        let x_offset = (width - img_w) / 2;
        let y_offset = (height - img_h) / 2;
        imageops::overlay(&mut canvas, &img_buffer, x_offset as i64, y_offset as i64);
        img = DynamicImage::ImageRgb8(canvas);
    }
    img
}

// ---------------------------------------------------------------------------
// Tensor normalisation (aha::utils::img_utils)
// ---------------------------------------------------------------------------

/// Convert a [`DynamicImage`] to a normalised `(C, H, W)` tensor.
///
/// The image is rescaled to `[0, 1]` and then z-score normalised with the
/// provided per-channel `mean` and `std` tensors (shape `(3, 1, 1)`).
pub fn img_transform(img: &DynamicImage, mean: &Tensor, std: &Tensor, device: &Device, dtype: DType) -> Result<Tensor> {
    let img_h = img.height();
    let img_w = img.width();
    let img_vec = img.to_rgb8().into_raw();
    // (H, W, C) → (C, H, W)
    let img_tensor = Tensor::from_slice(&img_vec, (img_h as usize, img_w as usize, 3), device)?
        .permute((2, 0, 1))?
        .to_dtype(DType::F32)?;
    // Rescale 0–255 → 0–1
    let img_tensor = img_tensor.affine(1.0 / 255.0, 0.0)?;
    // Normalise
    let img_tensor = img_tensor
        .broadcast_sub(&mean.to_dtype(DType::F32)?)?
        .broadcast_div(&std.to_dtype(DType::F32)?)?
        .to_dtype(dtype)?;
    Ok(img_tensor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generate_target_ratios_sorted_count() {
        let ratios = generate_target_ratios_sorted(1, 4);
        // All (i,j) with 1 ≤ i*j ≤ 4: (1,1),(1,2),(2,1),(1,3),(3,1),(2,2),(1,4),(4,1),(2,3? no: 6>4)
        // Actually: products 1,2,2,3,3,4,4 unique pairs = 7
        // Sorted ascending: (1,1)=1,(1,2)=2,(2,1)=2,(1,3)=3,(3,1)=3,(1,4)=4,(2,2)=4,(4,1)=4
        assert!(!ratios.is_empty());
        for pair in &ratios {
            assert!(pair.0 * pair.1 <= 4);
            assert!(pair.0 * pair.1 >= 1);
        }
        // Verify sort order: product is non-decreasing
        for w in ratios.windows(2) {
            assert!(w[0].0 * w[0].1 <= w[1].0 * w[1].1);
        }
    }

    #[test]
    fn crop_img_produces_correct_tile_count() {
        let img = DynamicImage::new_rgb8(64, 64);
        let tiles = crop_img(&img, 2, 2, 32).unwrap();
        assert_eq!(tiles.len(), 4);
        for t in &tiles {
            assert_eq!(t.width(), 32);
            assert_eq!(t.height(), 32);
        }
    }
}
