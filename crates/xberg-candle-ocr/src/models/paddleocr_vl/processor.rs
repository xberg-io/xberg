//! Image preprocessing for PaddleOCR-VL.
//!
//! Handles image loading, resizing, and normalization with JSON-driven configuration.
//! Adapted from aha's paddleocr_vl module.
//! Modified by Xberg; changes are listed in repo-root ATTRIBUTIONS.md § jhqxxx/aha (Modifications).

use candle_core::{DType, Device, Shape, Tensor};
use image::DynamicImage;

use crate::CandleOcrError;
use crate::error::Result;

use super::config::PaddleOCRVLPreprocessorConfig;

/// Processor for PaddleOCR-VL image preprocessing.
pub struct PaddleOCRVLProcessor {
    process_cfg: PaddleOCRVLPreprocessorConfig,
    device: Device,
    dtype: DType,
}

impl PaddleOCRVLProcessor {
    /// Create a new processor with the given configuration.
    pub fn new(config: PaddleOCRVLPreprocessorConfig, device: &Device, dtype: DType) -> Result<Self> {
        Ok(Self {
            process_cfg: config,
            device: device.clone(),
            dtype,
        })
    }

    /// Process a single image with mean/std normalization.
    pub fn process_img(&self, img: &DynamicImage, img_mean: &Tensor, img_std: &Tensor) -> Result<Tensor> {
        let img_h = img.height();
        let img_w = img.width();

        let (min_pixels, max_pixels) = crate::bounded_pixel_budget(
            self.process_cfg.patch_size,
            self.process_cfg.min_pixels as usize,
            self.process_cfg.max_pixels as usize,
        );
        let (resize_h, resize_w) = img_smart_resize(
            img_h,
            img_w,
            (self.process_cfg.patch_size * self.process_cfg.merge_size) as u32,
            u32::try_from(min_pixels).unwrap_or(u32::MAX),
            u32::try_from(max_pixels).unwrap_or(u32::MAX),
        )?;

        let img = img.resize_exact(resize_w, resize_h, image::imageops::FilterType::CatmullRom);
        let img_tensor = img_transform(&img, img_mean, img_std, &self.device, self.dtype)?;

        let img_tensor = img_tensor
            .unsqueeze(0)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Unsqueeze failed: {}", e)))?;

        Ok(img_tensor)
    }

    /// Process vision tensor into patch-based representation.
    pub fn process_vision_tensor(&self, img_tensor: &Tensor) -> Result<(Tensor, Tensor)> {
        let channel = img_tensor
            .dim(1)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Get channel dim: {}", e)))?;

        let grid_t = img_tensor
            .dim(0)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Get grid_t: {}", e)))?
            / self.process_cfg.temporal_patch_size;
        let grid_h = img_tensor
            .dim(2)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Get grid_h: {}", e)))?
            / self.process_cfg.patch_size;
        let grid_w = img_tensor
            .dim(3)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Get grid_w: {}", e)))?
            / self.process_cfg.patch_size;

        let shape = Shape::from(vec![
            grid_t,
            self.process_cfg.temporal_patch_size,
            channel,
            grid_h,
            self.process_cfg.patch_size,
            grid_w,
            self.process_cfg.patch_size,
        ]);

        let img_tensor = img_tensor
            .reshape(shape)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Initial reshape: {}", e)))?;

        let img_tensor = img_tensor
            .permute(vec![0, 3, 5, 2, 1, 4, 6])
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Permute: {}", e)))?;

        let img_tensor = img_tensor
            .reshape((
                grid_t * grid_h * grid_w,
                channel,
                self.process_cfg.patch_size,
                self.process_cfg.patch_size,
            ))
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Final reshape: {}", e)))?
            .contiguous()
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Contiguous: {}", e)))?;

        let grid_thw = Tensor::new(&[[grid_t as u32, grid_h as u32, grid_w as u32]], &self.device)
            .map_err(|e| CandleOcrError::InferenceFailed(format!("Grid tensor: {}", e)))?;

        Ok((img_tensor, grid_thw))
    }
}

/// Smart resize algorithm matching the original preprocessor.
fn img_smart_resize(img_h: u32, img_w: u32, factor: u32, min_pixels: u32, max_pixels: u32) -> Result<(u32, u32)> {
    let mut h = img_h as f64;
    let mut w = img_w as f64;
    let factor = factor as f64;

    if h < factor {
        w = (w * factor + h / 2.0) / h;
        h = factor;
    }
    if w < factor {
        h = (h * factor + w / 2.0) / w;
        w = factor;
    }

    let aspect = if h > w { h / w } else { w / h };
    if aspect > 200.0 {
        return Err(CandleOcrError::UnsupportedConfig(format!(
            "Aspect ratio {:.1} exceeds maximum of 200",
            aspect
        )));
    }

    let mut h_bar = ((h + factor / 2.0) / factor).floor() * factor;
    let mut w_bar = ((w + factor / 2.0) / factor).floor() * factor;

    let total_pixels = h_bar * w_bar;

    if total_pixels > max_pixels as f64 {
        let beta = ((h * w) / max_pixels as f64).sqrt();
        h_bar = ((h / beta / factor).floor()) * factor;
        w_bar = ((w / beta / factor).floor()) * factor;
    } else if total_pixels < min_pixels as f64 {
        let beta = (min_pixels as f64 / (h * w)).sqrt();
        h_bar = ((h * beta / factor).ceil()) * factor;
        w_bar = ((w * beta / factor).ceil()) * factor;
    }

    Ok((h_bar as u32, w_bar as u32))
}

/// Transform image to normalized tensor.
fn img_transform(
    img: &DynamicImage,
    img_mean: &Tensor,
    img_std: &Tensor,
    device: &Device,
    dtype: DType,
) -> Result<Tensor> {
    let img_rgb8 = img.to_rgb8();
    let raw: Vec<u8> = img_rgb8.into_raw();
    let height = img.height() as usize;
    let width = img.width() as usize;

    let tensor = Tensor::new(raw.as_slice(), device)
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Create tensor: {}", e)))?
        .reshape((height, width, 3))
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Reshape to hwc: {}", e)))?
        .permute(vec![2, 0, 1])
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Permute to chw: {}", e)))?
        .to_dtype(DType::F32)
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Convert to f32: {}", e)))?
        .affine(1.0 / 255.0, 0.0)
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Normalize to [0,1]: {}", e)))?
        .broadcast_sub(img_mean)
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Subtract mean: {}", e)))?
        .broadcast_div(img_std)
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Divide by std: {}", e)))?
        .to_dtype(dtype)
        .map_err(|e| CandleOcrError::InferenceFailed(format!("Convert dtype: {}", e)))?;

    Ok(tensor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_smart_resize_upscale() {
        let (h, w) = img_smart_resize(100, 100, 28, 147_384, 2_822_400).unwrap();
        assert_eq!(h % 28, 0);
        assert_eq!(w % 28, 0);
        assert!(h * w >= 147_384);
    }

    #[test]
    fn test_smart_resize_downscale() {
        let (h, w) = img_smart_resize(2000, 2000, 28, 147_384, 2_822_400).unwrap();
        assert_eq!(h % 28, 0);
        assert_eq!(w % 28, 0);
        assert!(h * w <= 2_822_400);
    }

    #[test]
    fn test_aspect_ratio_check() {
        let result = img_smart_resize(100, 30000, 28, 147_384, 2_822_400);
        assert!(result.is_err());
    }

    #[test]
    fn process_img_caps_the_patch_count_whatever_max_pixels_says() {
        let config = PaddleOCRVLPreprocessorConfig {
            do_convert_rgb: true,
            do_normalize: true,
            do_rescale: true,
            do_resize: true,
            image_mean: vec![0.5; 3],
            image_std: vec![0.5; 3],
            max_pixels: u32::MAX,
            merge_size: 2,
            min_pixels: 147_384,
            patch_size: 14,
            resample: 3,
            rescale_factor: 1.0 / 255.0,
            size: None,
            temporal_patch_size: 1,
        };
        let device = Device::Cpu;
        let processor = PaddleOCRVLProcessor::new(config, &device, DType::F32).unwrap();
        let mean = Tensor::new(&[0.5f32; 3], &device).unwrap().reshape((3, 1, 1)).unwrap();
        let img = DynamicImage::new_rgb8(3104, 3104);

        let pixels = processor.process_img(&img, &mean, &mean).unwrap();
        let (patches, grid) = processor.process_vision_tensor(&pixels).unwrap();

        assert_eq!(patches.dims(), &[9_216, 3, 14, 14]);
        assert_eq!(grid.to_vec2::<u32>().unwrap(), vec![vec![1, 96, 96]]);
    }
}
