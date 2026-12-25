//! ImageNet normalisation and classification helpers shared by the layout and table models.

/// ImageNet mean, by channel position. TATR applies it to R, G, B; the PaddleOCR models apply the
/// same values positionally to B, G, R (OpenCV order).
pub(super) const IMAGENET_MEAN: [f32; 3] = [0.485, 0.456, 0.406];

/// ImageNet standard deviation, in the order of [`IMAGENET_MEAN`].
pub(super) const IMAGENET_STD: [f32; 3] = [0.229, 0.224, 0.225];

/// `(alpha, beta)` such that `value * alpha + beta` normalises a `0..=255` value at channel
/// position `channel`.
#[cfg(feature = "pdf")]
pub(super) fn imagenet_alpha_beta(channel: usize) -> (f32, f32) {
    const INV_255: f32 = 1.0 / 255.0;
    (
        INV_255 / IMAGENET_STD[channel],
        -IMAGENET_MEAN[channel] / IMAGENET_STD[channel],
    )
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
