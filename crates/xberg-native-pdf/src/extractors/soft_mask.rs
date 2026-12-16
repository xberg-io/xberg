//! Applies an image's `/SMask` to its decoded pixels (ISO 32000-1 §11.6.5.3), so an extracted
//! image carries the alpha it is painted with.

use super::{PdfImage, PdfImageHandle, PdfImageSource, decode_ranges, extract_image_from_xobject};
use crate::error::{Error, Result};
use crate::object::Object;
use image::{DynamicImage, GrayImage};

/// Largest composited raster: 256 MiB at four bytes per pixel.
const MAX_COMPOSITE_PIXELS: u64 = 64 * 1024 * 1024;

/// An image's soft mask, applied to its pixels.
#[derive(Debug)]
pub enum SoftMaskedImage {
    /// Every mask sample is fully opaque, so the image is already what the page paints.
    Opaque,
    /// The image's pixels with the mask as their alpha channel: `LumaA8` for a gray image and
    /// `Rgba8` otherwise, at the larger of the two widths and heights.
    Composited(DynamicImage),
}

impl PdfImageHandle<'_> {
    /// Apply this image's `/SMask` to `image`, the result of [`Self::decode`].
    ///
    /// Returns `None` when the image names no soft-mask image XObject, or when the composited
    /// raster would exceed the size limit. In both cases the mask is not part of the result.
    pub fn apply_soft_mask(&self, image: &PdfImage) -> Result<Option<SoftMaskedImage>> {
        let PdfImageSource::XObject(reference) = self.source else {
            return Ok(None);
        };
        let object = self.doc.load_object(reference)?;
        let Some(mask_reference) = object
            .as_dict()
            .and_then(|dict| dict.get("SMask"))
            .and_then(Object::as_reference)
        else {
            return Ok(None);
        };
        let mask_object = self.doc.load_object(mask_reference)?;
        let Some(mask_dict) = mask_object.as_dict() else {
            return Ok(None);
        };
        if mask_dict.get("Subtype").and_then(Object::as_name) != Some("Image") {
            return Ok(None);
        }

        let _page = self.page_index.map(crate::extractors::warnings::page_scope);
        let mask = extract_image_from_xobject(
            Some(self.doc),
            &mask_object,
            Some(mask_reference),
            Some(&self.color_space_resources),
        )?;
        // A DCT or JPX stream keeps its stored samples, so its /Decode is still to be applied.
        let decode = (!mask.decode_folded_in())
            .then(|| decode_ranges(mask_dict.get("Decode"), 1))
            .flatten()
            .and_then(|ranges| ranges.first().copied());
        let mut alpha = mask.into_dynamic_image()?.into_luma8();
        if let Some((low, high)) = decode {
            for pixel in alpha.pixels_mut() {
                let value = low + f32::from(pixel[0]) / 255.0 * (high - low);
                pixel[0] = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        if alpha.as_raw().is_empty() {
            return Err(Error::Image("soft mask carries no sample".to_string()));
        }
        if alpha.as_raw().iter().all(|&sample| sample == u8::MAX) {
            return Ok(Some(SoftMaskedImage::Opaque));
        }

        let color = image.to_dynamic_image()?;
        let Some(size) = composite_size((color.width(), color.height()), alpha.dimensions()) else {
            return Ok(None);
        };
        Ok(Some(SoftMaskedImage::Composited(composite(color, &alpha, size))))
    }
}

/// The raster that keeps every sample of both the image and its mask, if it is within the limit.
fn composite_size(image: (u32, u32), mask: (u32, u32)) -> Option<(u32, u32)> {
    let (width, height) = (image.0.max(mask.0), image.1.max(mask.1));
    (u64::from(width) * u64::from(height) <= MAX_COMPOSITE_PIXELS).then_some((width, height))
}

/// Both rasters map to the same unit square, so each is sampled by nearest neighbour.
fn composite(color: DynamicImage, alpha: &GrayImage, (width, height): (u32, u32)) -> DynamicImage {
    let nearest = |position: u32, from: u32, to: u32| (u64::from(position) * u64::from(to) / u64::from(from)) as u32;
    let alpha_at = |x, y| alpha.get_pixel(nearest(x, width, alpha.width()), nearest(y, height, alpha.height()))[0];
    let (color_width, color_height) = (color.width(), color.height());
    let color_at = |x, y| (nearest(x, width, color_width), nearest(y, height, color_height));
    match color {
        DynamicImage::ImageLuma8(gray) => {
            DynamicImage::ImageLumaA8(image::GrayAlphaImage::from_fn(width, height, |x, y| {
                let (cx, cy) = color_at(x, y);
                image::LumaA([gray.get_pixel(cx, cy)[0], alpha_at(x, y)])
            }))
        }
        other => {
            let rgb = other.into_rgb8();
            DynamicImage::ImageRgba8(image::RgbaImage::from_fn(width, height, |x, y| {
                let (cx, cy) = color_at(x, y);
                let [r, g, b] = rgb.get_pixel(cx, cy).0;
                image::Rgba([r, g, b, alpha_at(x, y)])
            }))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composite_size_keeps_the_larger_axes_up_to_the_limit() {
        assert_eq!(composite_size((2, 9), (7, 3)), Some((7, 9)));
        assert_eq!(composite_size((8192, 8192), (1, 1)), Some((8192, 8192)));
        assert_eq!(composite_size((8193, 1), (1, 8192)), None);
    }
}
