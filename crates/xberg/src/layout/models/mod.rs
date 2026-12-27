#[cfg(any(
    feature = "pdf",
    all(feature = "layout-detection", any(feature = "ocr", feature = "ocr-wasm"))
))]
mod normalize;
#[cfg(feature = "layout-detection")]
/// PP-DocLayout-V3 layout detection model. ORT-only: engine-neutral on the seam, but a
/// tract 0.23.4 `LayerNormalization` op-translation bug leaves it unrunnable under tract
/// (see `docs-site/src/content/docs/concepts/tract-inference.md`), so it is gated out of `layout-detection-tract` builds.
pub mod pp_doclayout_v3;
#[cfg(feature = "layout-detection")]
/// PP-DocLayout-V4 layout detection model. ORT-only (same tract limitation as V3).
/// Predicts quadrilateral regions, reading order and page-level geometric deformation.
pub mod pp_doclayout_v4;
/// RT-DETR v2 layout detection model. Engine-neutral (runs on the `crate::inference`
/// seam) — available under both `layout-detection` (ORT) and `layout-detection-tract` (tract).
pub mod rtdetr;
#[cfg(all(feature = "layout-detection", feature = "pdf"))]
/// SLANeXT table structure recognition model. ORT-only (bare `ort::Session`; tract's
/// `Loop` op is unimplemented).
pub mod slanet;
#[cfg(feature = "pdf")]
/// Binary classifier for distinguishing wired vs wireless tables. Engine-neutral (runs
/// on the `crate::inference` seam) — available under both `layout-detection` (ORT) and
/// `layout-detection-tract` (tract).
pub mod table_classifier;
#[cfg(all(
    feature = "layout-detection",
    any(feature = "pdf", feature = "ocr", feature = "ocr-wasm")
))]
/// Table Transformer (TATR) table structure recognition model. ORT-only (bare
/// `ort::Session`; quantized export tract cannot unify — see `docs-site/src/content/docs/concepts/tract-inference.md`).
pub mod tatr;
#[cfg(feature = "layout-detection")]
/// YOLO-based layout detection models (DocLayNet, DocStructBench, YOLOX variants). ORT-only
/// (bare `ort::Session`).
pub mod yolo;

use image::RgbImage;

use crate::layout::error::LayoutError;
use crate::layout::types::{LayoutDetection, PageDeformation};

/// Detections plus the page-level deformation one layout forward produced.
#[cfg_attr(alef, alef(skip))]
#[derive(Debug, Clone)]
pub struct LayoutModelOutput {
    /// Ordered layout detections for the page.
    pub detections: Vec<LayoutDetection>,
    /// Page-level geometric deformation, when the model predicts one.
    pub deformation: Option<PageDeformation>,
}

impl LayoutModelOutput {
    /// Wrap detections that carry no page deformation.
    #[must_use]
    pub fn new(detections: Vec<LayoutDetection>) -> Self {
        Self {
            detections,
            deformation: None,
        }
    }
}

/// Common interface for all layout detection model backends.
#[cfg_attr(alef, alef(skip))]
pub trait LayoutModel: Send {
    /// Run layout detection on an image using the default confidence threshold.
    fn detect(&mut self, img: &RgbImage) -> Result<Vec<LayoutDetection>, LayoutError>;

    /// Run layout detection with the default threshold and return the regions in the reading
    /// order the model reports.
    ///
    /// The default returns `None` without running inference, leaving the order to the caller.
    #[cfg_attr(alef, alef(skip))]
    fn detect_in_reading_order(&mut self, _img: &RgbImage) -> Result<Option<Vec<LayoutDetection>>, LayoutError> {
        Ok(None)
    }

    /// Run layout detection with a custom confidence threshold.
    fn detect_with_threshold(&mut self, img: &RgbImage, threshold: f32) -> Result<Vec<LayoutDetection>, LayoutError>;

    /// Run layout detection on a batch of images in a single model call.
    ///
    /// Returns one `Vec<LayoutDetection>` per input image (same order).
    /// `threshold` overrides the model's default confidence cutoff when `Some`.
    ///
    /// The default implementation is a sequential fallback: models that support
    /// true batched inference (e.g. [`rtdetr::RtDetrModel`]) override this.
    fn detect_batch(
        &mut self,
        images: &[&RgbImage],
        threshold: Option<f32>,
    ) -> Result<Vec<Vec<LayoutDetection>>, LayoutError> {
        images
            .iter()
            .map(|img| match threshold {
                Some(t) => self.detect_with_threshold(img, t),
                None => self.detect(img),
            })
            .collect()
    }

    /// Run layout detection and return the page deformation alongside detections.
    ///
    /// Models that do not predict deformation inherit the plain detection path.
    fn detect_page(&mut self, img: &RgbImage) -> Result<LayoutModelOutput, LayoutError> {
        Ok(LayoutModelOutput::new(self.detect(img)?))
    }

    /// Run layout detection with a custom threshold and return page deformation.
    fn detect_page_with_threshold(&mut self, img: &RgbImage, threshold: f32) -> Result<LayoutModelOutput, LayoutError> {
        Ok(LayoutModelOutput::new(self.detect_with_threshold(img, threshold)?))
    }

    /// Run a batch of layout forwards and return each page's detections and deformation.
    fn detect_pages_batch(
        &mut self,
        images: &[&RgbImage],
        threshold: Option<f32>,
    ) -> Result<Vec<LayoutModelOutput>, LayoutError> {
        Ok(self
            .detect_batch(images, threshold)?
            .into_iter()
            .map(LayoutModelOutput::new)
            .collect())
    }

    /// Human-readable model name.
    fn name(&self) -> &str;
}
