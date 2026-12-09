//! What the samples of a `/Separation` image paint. (GH#3972)

use std::collections::HashMap;
use std::sync::Arc;

use crate::cache::MutexExt;
use crate::color::RenderingIntent;
use crate::document::PdfDocument;
use crate::error::{Error, Result};
use crate::object::Object;

/// Tables a document keeps before it starts over: a page rarely paints more than a few spot inks.
const MAX_CACHED_TABLES: usize = 64;

/// Tint tables keyed by the colour space, `/Decode` range and rendering intent they were built
/// for, so the images of one colour space share one table instead of evaluating the tint transform
/// 256 times per image.
#[derive(Debug, Default)]
pub(crate) struct TintTableCache(HashMap<String, Option<Arc<SeparationTintLut>>>);

/// The sRGB colour a `/Separation` colour space's tint transform gives each 8-bit sample `s`
/// (ISO 32000-1 §8.6.6.4): the tint `s / 255`, or `Dmin + s / 255 · (Dmax − Dmin)` for a `/Decode`
/// range the stored samples have not had applied. Tint 0 is no ink, so it shows the paper, and
/// tint 1 is full ink. Reading the tints as gray luminance instead renders the image as its
/// negative.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct SeparationTintLut {
    rgb: Box<[[u8; 3]; 256]>,
    neutral: bool,
}

/// The tint table of `space`, a `[/Separation name alternate tintTransform]` array, from the
/// document's cache or built and cached. `decode` is the `/Decode` range still owed to the stored
/// samples. `None` for `/Separation /None`, which paints nothing, and for an alternate space the
/// colour resolver does not model, so such an image keeps its samples as they are.
pub(crate) fn separation_tints(
    doc: &PdfDocument,
    space: &Object,
    decode: Option<(f32, f32)>,
    intent: RenderingIntent,
) -> Option<Arc<SeparationTintLut>> {
    let key = format!("{space:?}|{decode:?}|{intent:?}");
    if let Some(cached) = doc.separation_tint_cache.lock_or_recover().0.get(&key) {
        return cached.clone();
    }
    let table = SeparationTintLut::build(doc, space, decode.unwrap_or((0.0, 1.0)), intent).map(Arc::new);
    let mut cache = doc.separation_tint_cache.lock_or_recover();
    if cache.0.len() >= MAX_CACHED_TABLES {
        cache.0.clear();
    }
    cache.0.insert(key, table.clone());
    table
}

/// Whether the colour resolver converts `space`'s alternate to sRGB, rather than reading its
/// first component as gray.
pub(super) fn alternate_is_modeled(doc: &PdfDocument, space: &Object) -> bool {
    let Some(alternate) = space.as_array().and_then(|array| array.get(2)) else {
        return false;
    };
    let Ok(alternate) = doc.resolve_object(alternate) else {
        return false;
    };
    let family = alternate.as_name().or_else(|| {
        alternate
            .as_array()
            .and_then(|array| array.first())
            .and_then(Object::as_name)
    });
    matches!(
        family,
        Some(
            "DeviceGray"
                | "G"
                | "DeviceRGB"
                | "RGB"
                | "DeviceCMYK"
                | "CMYK"
                | "CalGray"
                | "CalRGB"
                | "ICCBased"
                | "Lab"
        )
    )
}

#[cfg(test)]
thread_local! {
    static EVALUATION_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// How many colours this thread has evaluated for tint tables, DeviceN images and tinted palettes.
#[cfg(test)]
pub(crate) fn evaluation_count() -> usize {
    EVALUATION_COUNT.with(std::cell::Cell::get)
}

/// Run `body` with a function giving the sRGB colour of `components` in a colour space, projected
/// the way a fill in that space is projected, or `None` where the colour resolver paints nothing
/// or per plate.
pub(super) fn with_colour_evaluator<T>(
    doc: &PdfDocument,
    intent: RenderingIntent,
    body: impl FnOnce(&dyn Fn(&Object, &[f32]) -> Option<[u8; 3]>) -> T,
) -> T {
    use crate::rendering::resolution::color::{ColorResolver, cmyk_to_rgb_via_intent};
    use crate::rendering::resolution::{IccTransformCache, LogicalColor, ResolutionContext, ResolvedColor};

    let spaces = HashMap::new();
    let output_intent = doc.output_intent_cmyk_profile();
    let transforms = IccTransformCache::new();
    let ctx = ResolutionContext::new(doc, &spaces)
        .with_output_intent(output_intent.as_ref())
        .with_rendering_intent(intent)
        .with_icc_transform_cache(Some(&transforms));
    let resolver = ColorResolver::new();
    let to_byte = |value: f32| (value.clamp(0.0, 1.0) * 255.0).round() as u8;
    let evaluate = |space: &Object, components: &[f32]| {
        #[cfg(test)]
        EVALUATION_COUNT.with(|count| count.set(count.get() + 1));
        let logical = LogicalColor::Spaced {
            space,
            components: components.iter().copied().collect(),
        };
        let (r, g, b) = match resolver.resolve(&logical, &ctx, 1.0).ok()? {
            ResolvedColor::Rgba { a, .. } if a == 0.0 => return None,
            ResolvedColor::Rgba { r, g, b, .. } | ResolvedColor::IccCmyk { r, g, b, .. } => (r, g, b),
            ResolvedColor::Cmyk { c, m, y, k, .. } => cmyk_to_rgb_via_intent(c, m, y, k, &ctx),
            ResolvedColor::PerChannel { .. } => return None,
        };
        Some([to_byte(r), to_byte(g), to_byte(b)])
    };
    body(&evaluate)
}

impl SeparationTintLut {
    /// Evaluate the tint transform at each 8-bit sample over the `(Dmin, Dmax)` range.
    fn build(doc: &PdfDocument, space: &Object, (dmin, dmax): (f32, f32), intent: RenderingIntent) -> Option<Self> {
        if !alternate_is_modeled(doc, space) {
            return None;
        }
        let mut rgb = Box::new([[0u8; 3]; 256]);
        with_colour_evaluator(doc, intent, |evaluate| {
            for (sample, entry) in rgb.iter_mut().enumerate() {
                *entry = evaluate(space, &[dmin + sample as f32 / 255.0 * (dmax - dmin)])?;
            }
            Some(())
        })?;
        let neutral = rgb.iter().all(|&[r, g, b]| r == g && g == b);
        Some(Self { rgb, neutral })
    }

    /// Map one tint per pixel to the colour it paints: gray when every colour is neutral.
    pub(crate) fn map_samples(&self, width: u32, height: u32, tints: &[u8]) -> Result<image::DynamicImage> {
        let invalid = || Error::Decode("Invalid image dimensions".to_string());
        if self.neutral {
            let gray = tints.iter().map(|&tint| self.rgb[usize::from(tint)][0]).collect();
            image::GrayImage::from_raw(width, height, gray)
                .ok_or_else(invalid)
                .map(image::DynamicImage::ImageLuma8)
        } else {
            let rgb = tints.iter().flat_map(|&tint| self.rgb[usize::from(tint)]).collect();
            image::RgbImage::from_raw(width, height, rgb)
                .ok_or_else(invalid)
                .map(image::DynamicImage::ImageRgb8)
        }
    }

    /// [`Self::map_samples`] over a decoded image of tints.
    pub(crate) fn map_image(&self, tints: image::DynamicImage) -> Result<image::DynamicImage> {
        let gray = tints.into_luma8();
        self.map_samples(gray.width(), gray.height(), gray.as_raw())
    }

    /// Map an RGBA raster whose colour channels each hold the tint, leaving alpha.
    pub(crate) fn map_rgba(&self, rgba: &mut image::RgbaImage) {
        for pixel in rgba.pixels_mut() {
            let [r, g, b] = self.rgb[usize::from(pixel[0])];
            pixel.0 = [r, g, b, pixel[3]];
        }
    }
}
