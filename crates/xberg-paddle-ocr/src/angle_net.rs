use std::borrow::Cow;

use crate::{
    base_net::BaseNet,
    constants::{IMAGENET_MEAN_VALUES, IMAGENET_NORM_VALUES},
    inference::{self, ModelBackend},
    ocr_error::OcrError,
    ocr_result::Angle,
    ocr_utils::OcrUtils,
};

const ANGLE_DST_WIDTH: u32 = 160;
const ANGLE_DST_HEIGHT: u32 = 80;
const ANGLE_COLS: usize = 2;
/// Crops per classifier inference, matching the PaddleOCR default `cls_batch_num`.
const ANGLE_BATCH_SIZE: usize = 6;

pub struct AngleNet {
    backend: Option<Box<dyn ModelBackend>>,
}

impl std::fmt::Debug for AngleNet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AngleNet")
            .field("initialized", &self.backend.is_some())
            .field("backend", &self.backend.as_ref().map(|backend| backend.name()))
            .finish()
    }
}

impl BaseNet for AngleNet {
    fn new() -> Self {
        Self { backend: None }
    }

    fn set_backend(&mut self, backend: Option<Box<dyn ModelBackend>>) {
        self.backend = backend;
    }
}

impl AngleNet {
    /// Whether a classifier model is loaded. Without one, only `do_angle = false` reads succeed.
    pub fn is_initialized(&self) -> bool {
        self.backend.is_some()
    }

    pub fn get_angles(
        &self,
        part_imgs: &[image::RgbImage],
        do_angle: bool,
        most_angle: bool,
        cls_thresh: f32,
    ) -> Result<Vec<Angle>, OcrError> {
        self.get_angles_with(
            part_imgs.len(),
            &|index| Cow::Borrowed(&part_imgs[index]),
            do_angle,
            most_angle,
            cls_thresh,
            &|| false,
        )
    }

    /// [`Self::get_angles`] over `count` crops that `load` produces one batch at a time,
    /// asking `should_stop` before each batch.
    pub(crate) fn get_angles_with<'a>(
        &self,
        count: usize,
        load: &dyn Fn(usize) -> Cow<'a, image::RgbImage>,
        do_angle: bool,
        most_angle: bool,
        cls_thresh: f32,
        should_stop: &dyn Fn() -> bool,
    ) -> Result<Vec<Angle>, OcrError> {
        // Checked before the loop so a read with no regions fails the same way as one with text.
        if do_angle && self.backend.is_none() {
            return Err(OcrError::SessionNotInitialized);
        }

        let mut angles = Vec::with_capacity(count);

        if do_angle {
            for start in (0..count).step_by(ANGLE_BATCH_SIZE) {
                if should_stop() {
                    return Err(OcrError::Cancelled);
                }
                let end = count.min(start + ANGLE_BATCH_SIZE);
                let chunk = (start..end).map(load).collect::<Vec<_>>();
                angles.extend(self.get_angles_batch(&chunk, cls_thresh)?);
            }
        } else {
            angles.extend((0..count).map(|_| Angle::default()));
        }

        if do_angle && most_angle {
            let sum: i32 = angles.iter().map(|x| x.index).sum();
            let half_percent = angles.len() as f32 / 2.0;
            let most_angle_index = if (sum as f32) < half_percent { 0 } else { 1 };

            for angle in angles.iter_mut() {
                angle.index = most_angle_index;
            }
        }

        Ok(angles)
    }

    /// Classifies a chunk in one inference. A model exported with a fixed batch of one, or any
    /// batched failure, falls back to per-crop inference so those models keep working and a
    /// genuine error is still reported against a single crop.
    fn get_angles_batch(&self, imgs: &[Cow<'_, image::RgbImage>], cls_thresh: f32) -> Result<Vec<Angle>, OcrError> {
        let Some(backend) = &self.backend else {
            return Err(OcrError::SessionNotInitialized);
        };
        if imgs.len() > 1 {
            let mut batch =
                ndarray::Array4::<f32>::zeros((imgs.len(), 3, ANGLE_DST_HEIGHT as usize, ANGLE_DST_WIDTH as usize));
            for (i, img) in imgs.iter().enumerate() {
                batch
                    .index_axis_mut(ndarray::Axis(0), i)
                    .assign(&Self::preprocess(img).index_axis_move(ndarray::Axis(0), 0));
            }
            if let Ok((shape, data)) = inference::run_flat(backend.as_ref(), batch.into_dyn())
                && shape.first() == Some(&imgs.len())
                && data.len() == imgs.len() * ANGLE_COLS
            {
                return Ok(data
                    .as_chunks::<ANGLE_COLS>()
                    .0
                    .iter()
                    .map(|scores| Self::angle_from_scores(scores, cls_thresh))
                    .collect());
            }
        }
        imgs.iter().map(|img| self.get_angle(img, cls_thresh)).collect()
    }

    fn preprocess(img_src: &image::RgbImage) -> ndarray::Array4<f32> {
        let angle_img = image::imageops::resize(
            img_src,
            ANGLE_DST_WIDTH,
            ANGLE_DST_HEIGHT,
            image::imageops::FilterType::Triangle,
        );
        OcrUtils::substract_mean_normalize(&angle_img, &IMAGENET_MEAN_VALUES, &IMAGENET_NORM_VALUES)
    }

    fn get_angle(&self, img_src: &image::RgbImage, cls_thresh: f32) -> Result<Angle, OcrError> {
        let Some(backend) = &self.backend else {
            return Err(OcrError::SessionNotInitialized);
        };

        let input_tensors = Self::preprocess(img_src);
        let (_, src_data) = inference::run_flat(backend.as_ref(), input_tensors.into_dyn())?;

        Ok(Self::angle_from_scores(&src_data, cls_thresh))
    }

    fn angle_from_scores(scores: &[f32], cls_thresh: f32) -> Angle {
        let mut angle = Self::score_to_angle(scores, ANGLE_COLS);
        if angle.score < cls_thresh {
            angle.index = 0;
        }
        angle
    }

    fn score_to_angle(src_data: &[f32], angle_cols: usize) -> Angle {
        let mut angle = Angle::default();
        let mut max_value = f32::MIN;
        let mut angle_index = 0;

        for (i, value) in src_data.iter().take(angle_cols).enumerate() {
            if *value > max_value {
                max_value = *value;
                angle_index = i as i32;
            }
        }

        angle.index = angle_index;
        angle.score = max_value;
        angle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct UprightClassifier;

    impl ModelBackend for UprightClassifier {
        fn name(&self) -> &str {
            "stub"
        }

        fn run(&self, _input: inference::Tensor) -> Result<inference::Tensor, OcrError> {
            Ok(ndarray::arr2(&[[0.99_f32, 0.01]]).into_dyn())
        }
    }

    fn regions() -> Vec<image::RgbImage> {
        vec![image::RgbImage::new(64, 16), image::RgbImage::new(32, 16)]
    }

    #[test]
    fn a_read_without_angle_classification_needs_no_classifier() {
        let net = AngleNet::new();
        assert!(!net.is_initialized());

        let angles = net
            .get_angles(&regions(), false, false, 0.9)
            .expect("no classifier is consulted");

        assert_eq!(angles.len(), 2);
        assert!(angles.iter().all(|angle| angle.index == 0 && angle.score == 0.0));
    }

    #[test]
    fn angle_classification_without_a_classifier_fails_instead_of_skipping() {
        let error = AngleNet::new()
            .get_angles(&regions(), true, false, 0.9)
            .expect_err("a missing classifier must not read as upright text");

        assert!(matches!(error, OcrError::SessionNotInitialized));
    }

    #[test]
    fn angle_classification_without_a_classifier_fails_with_no_regions() {
        let error = AngleNet::new()
            .get_angles(&[], true, false, 0.9)
            .expect_err("a missing classifier fails whatever the page holds");

        assert!(matches!(error, OcrError::SessionNotInitialized));
    }

    #[test]
    fn a_loaded_classifier_scores_every_region() {
        let mut net = AngleNet::new();
        net.set_backend(Some(Box::new(UprightClassifier)));
        assert!(net.is_initialized());

        let angles = net
            .get_angles(&regions(), true, false, 0.9)
            .expect("the classifier runs");

        assert_eq!(angles.len(), 2);
        assert!(angles.iter().all(|angle| angle.index == 0 && angle.score == 0.99));
    }

    /// Scores each batch item from its own pixel mean, for any batch size.
    struct MeanClassifier {
        max_batch: usize,
        runs: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    }

    impl MeanClassifier {
        fn new(max_batch: usize) -> (Self, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
            let runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
            (
                Self {
                    max_batch,
                    runs: runs.clone(),
                },
                runs,
            )
        }
    }

    impl ModelBackend for MeanClassifier {
        fn name(&self) -> &str {
            "mean-stub"
        }

        fn run(&self, input: inference::Tensor) -> Result<inference::Tensor, OcrError> {
            let batch = input.shape()[0];
            self.runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if batch > self.max_batch {
                return Err(OcrError::SessionNotInitialized);
            }
            let rows = (0..batch).map(|i| {
                let mean = input.index_axis(ndarray::Axis(0), i).mean().unwrap_or(0.0);
                let upright = 1.0 / (1.0 + (-mean).exp());
                [upright, 1.0 - upright]
            });
            let flat: Vec<f32> = rows.flatten().collect();
            Ok(ndarray::Array2::from_shape_vec((batch, 2), flat)
                .expect("shape")
                .into_dyn())
        }
    }

    fn varied_crops(count: u8) -> Vec<image::RgbImage> {
        (0..count)
            .map(|i| {
                image::RgbImage::from_pixel(
                    40 + u32::from(i) * 7,
                    20,
                    image::Rgb([
                        (u32::from(i) * 37 % 256) as u8,
                        (255 - u32::from(i) * 17 % 256) as u8,
                        (u32::from(i) * 11) as u8,
                    ]),
                )
            })
            .collect()
    }

    fn per_crop(net: &AngleNet, crops: &[image::RgbImage], thresh: f32) -> Vec<Angle> {
        crops
            .iter()
            .map(|c| net.get_angle(c, thresh).expect("single"))
            .collect()
    }

    #[test]
    fn batched_classification_equals_per_crop_classification() {
        let mut net = AngleNet::new();
        let (classifier, runs) = MeanClassifier::new(usize::MAX);
        net.set_backend(Some(Box::new(classifier)));
        let crops = varied_crops(14);

        for thresh in [0.0, 0.5, 0.9] {
            runs.store(0, std::sync::atomic::Ordering::SeqCst);
            let batched = net.get_angles(&crops, true, false, thresh).expect("batched");
            assert_eq!(runs.load(std::sync::atomic::Ordering::SeqCst), 3);
            let single = per_crop(&net, &crops, thresh);
            assert_eq!(batched.len(), single.len());
            for (b, s) in batched.iter().zip(&single) {
                assert_eq!(b.index, s.index);
                assert_eq!(b.score, s.score);
            }
        }
        let mixed = per_crop(&net, &crops, 0.0);
        assert!(mixed.iter().any(|a| a.index == 0) && mixed.iter().any(|a| a.index == 1));
    }

    #[test]
    fn a_classifier_limited_to_one_crop_per_run_gives_the_same_angles() {
        let mut limited = AngleNet::new();
        limited.set_backend(Some(Box::new(MeanClassifier::new(1).0)));
        let mut free = AngleNet::new();
        free.set_backend(Some(Box::new(MeanClassifier::new(usize::MAX).0)));
        let crops = varied_crops(9);

        let a = limited.get_angles(&crops, true, false, 0.5).expect("fallback");
        let b = free.get_angles(&crops, true, false, 0.5).expect("batched");
        assert!(a.iter().zip(&b).all(|(x, y)| x.index == y.index && x.score == y.score));
    }
}
