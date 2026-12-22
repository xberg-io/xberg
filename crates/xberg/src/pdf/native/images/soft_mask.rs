//! Decodes one listed image with its soft mask.

use super::{PageImageOutcome, image_outcome_from_decoded};

/// One listed image, decoded and encoded.
pub(super) struct DecodedHandle {
    pub(super) outcome: PageImageOutcome,
    /// The image's `/SMask` is part of the outcome, so it is not also returned on its own.
    pub(super) soft_mask_applied: bool,
}

/// Decode one handle into its outcome, with its `/SMask` as the alpha channel. A soft mask that
/// cannot be applied is left to be returned on its own, flagged `is_mask`. `None` when the image
/// itself does not decode.
pub(super) fn decode_handle(
    handle: &xberg_native_pdf::PdfImageHandle<'_>,
    page_idx: usize,
    page_number: u32,
    alt_text: Option<String>,
    max_image_dimension: Option<u32>,
) -> Option<DecodedHandle> {
    crate::core::config::concurrency::run_parallel(|| {
        let mut image = match handle.decode() {
            Ok(image) => image,
            Err(error) => {
                tracing::debug!(page = page_idx, "image decompression failed: {error}");
                return None;
            }
        };
        let soft_mask = handle.apply_soft_mask_taking(&mut image).unwrap_or_else(|error| {
            tracing::debug!(page = page_idx, "soft mask could not be applied: {error}");
            None
        });
        let soft_mask_applied = soft_mask.is_some();
        let outcome = image_outcome_from_decoded(image, soft_mask, page_number, alt_text, max_image_dimension).map(
            |mut extracted| {
                extracted.is_mask = handle.is_mask();
                extracted
            },
        );
        Some(DecodedHandle {
            outcome,
            soft_mask_applied,
        })
    })
}
