//! ImageNet normalisation and classification helpers shared by the layout and table models.

/// ImageNet mean, by channel position. An RGB model applies it to R, G, B; the PaddleOCR models
/// apply the same values positionally to B, G, R (OpenCV order).
const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];

/// ImageNet standard deviation, in the order of [`IMAGENET_MEAN`].
const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

/// The order in which a model takes the colour planes of its input.
// A build with the models of one order only constructs one variant. ~keep
#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub(super) enum ChannelOrder {
    Rgb,
    Bgr,
}

/// ImageNet normalisation of an RGB pixel into the planes of a model's input.
pub(super) struct ImageNetNormalizer {
    /// The pixel channel each plane takes.
    source: [usize; 3],
    alpha: [f32; 3],
    beta: [f32; 3],
}

impl ImageNetNormalizer {
    pub(super) fn new(order: ChannelOrder) -> Self {
        const INV_255: f32 = 1.0 / 255.0;
        Self {
            source: match order {
                ChannelOrder::Rgb => [0, 1, 2],
                ChannelOrder::Bgr => [2, 1, 0],
            },
            alpha: std::array::from_fn(|plane| INV_255 / IMAGENET_STD[plane]),
            beta: std::array::from_fn(|plane| -IMAGENET_MEAN[plane] / IMAGENET_STD[plane]),
        }
    }

    /// The value of each plane for the pixel `rgb`.
    #[inline]
    pub(super) fn normalize(&self, rgb: [u8; 3]) -> [f32; 3] {
        std::array::from_fn(|plane| f32::from(rgb[self.source[plane]]) * self.alpha[plane] + self.beta[plane])
    }
}

/// Softmax over a slice, returning `(argmax_index, max_probability)`.
#[cfg(feature = "layout-detection")]
pub(super) fn softmax_argmax(logits: &[f32]) -> (usize, f32) {
    let max_val = logits.iter().copied().fold(f32::NEG_INFINITY, f32::max);

    let mut sum = 0.0f32;
    let mut probs = Vec::with_capacity(logits.len());
    for &v in logits {
        let e = (v - max_val).exp();
        probs.push(e);
        sum += e;
    }

    let inv_sum = 1.0 / sum;
    let mut best_idx = 0;
    let mut best_prob = 0.0f32;
    for (i, p) in probs.iter().enumerate() {
        let prob = p * inv_sum;
        if prob > best_prob {
            best_prob = prob;
            best_idx = i;
        }
    }

    (best_idx, best_prob)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_value_matches_the_direct_formula_in_both_orders() {
        for (order, source) in [(ChannelOrder::Rgb, [0, 1, 2]), (ChannelOrder::Bgr, [2, 1, 0])] {
            let normalizer = ImageNetNormalizer::new(order);
            for value in 0..=u8::MAX {
                // The channels differ, so a plane that takes the wrong one fails. ~keep
                let rgb = [value, value.wrapping_add(85), value.wrapping_add(170)];
                let planes = normalizer.normalize(rgb);
                for (plane, channel) in source.into_iter().enumerate() {
                    let expected = (f32::from(rgb[channel]) / 255.0 - IMAGENET_MEAN[plane]) / IMAGENET_STD[plane];
                    assert!(
                        (planes[plane] - expected).abs() < 1e-6,
                        "{order:?} {rgb:?} plane {plane}: {} against {expected}",
                        planes[plane]
                    );
                }
            }
        }
    }
}
