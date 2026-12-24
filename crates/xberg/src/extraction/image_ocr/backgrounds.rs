//! More reads of a transparent picture whose visible ink mixes dark and light colours.
//!
//! The picture is read on grey, the one background that shows both inks. Grey lowers the contrast of
//! each, so white and black each show words that grey loses. Those reads only add words: the read on
//! grey stands as it is. No read sees the colour hidden under a fully transparent pixel. ~keep

use bytes::Bytes;

use super::read_union::join_background_read;
use crate::core::config::OcrConfig;
use crate::core::extractor::cacheability;
use crate::types::{ExtractedDocument, OcrElement};

/// How often a running read asks whether the time limit stopped the extraction.
#[cfg(not(target_arch = "wasm32"))]
const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Ask for word elements with their places and confidence, which the union needs.
/// The caller's own element settings apply to the published result.
pub(crate) fn ask_for_words(config: &mut OcrConfig) {
    config.element_config = Some(super::word_elements());
}

/// Read each of `others`, the same picture on other backgrounds, and add to `result` the sure words
/// that it lacks. Nothing of `result` is removed.
///
/// An engine that reports no confidence is not asked again, unless it found nothing: nothing would
/// keep its misreads out. A read that fails or meets the time limit adds nothing and keeps the
/// extraction out of the cache: its text is not the complete one.
///
/// The config of every read must ask for word elements, see [`ask_for_words`]. Call this after the
/// other reads of the picture, because the time limit can drop only these.
pub(crate) async fn add_other_backgrounds<F, Fut>(
    result: &mut crate::Result<ExtractedDocument>,
    others: Vec<Bytes>,
    read: F,
) where
    F: Fn(Bytes) -> Fut,
    Fut: Future<Output = crate::Result<ExtractedDocument>>,
{
    let Ok(kept) = result.as_mut() else { return };
    if !measures_confidence(kept) {
        return;
    }
    for other in others {
        match before_the_time_limit(read(other)).await {
            Some(Ok(other)) => join_background_read(kept, &other),
            Some(Err(error)) => {
                cacheability::invalidate_current();
                tracing::debug!(%error, "OCR of a transparent picture on another background failed");
            }
            None => {
                cacheability::invalidate_current();
                tracing::warn!("The time limit left out an OCR read of a transparent picture");
                return;
            }
        }
    }
}

/// The output of `read`, or nothing when the extraction time limit is reached before or during it.
///
/// The mark asks the timeout wrapper for its grace period, as a page loop does, so the extraction
/// returns the reads it has in place of the timeout error.
async fn before_the_time_limit<R>(read: impl Future<Output = R>) -> Option<R> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(token) = cacheability::ocr_stop_token() {
        if cacheability::ocr_stop_requested() {
            return None;
        }
        let grace = token.enter_page_loop();
        let stopped = async {
            while !token.stop_requested() {
                tokio::time::sleep(STOP_POLL).await;
            }
        };
        let output = tokio::select! {
            output = read => Some(output),
            () = stopped => None,
        };
        drop(grace);
        if token.stop_requested() {
            token.note_background_read_overtaken();
        }
        return output;
    }
    Some(read.await)
}

/// Record a picture of `page` that the time limit left unread: its first read failed, and the limit
/// was reached. A picture that has its first read loses at most reads that add to it, so call this after
/// the first read only.
pub(crate) fn note_an_unread_picture(first: &crate::Result<ExtractedDocument>, page: Option<u32>) {
    #[cfg(target_arch = "wasm32")]
    let _ = (first, page);
    #[cfg(not(target_arch = "wasm32"))]
    if first.is_err()
        && let Some(token) = cacheability::ocr_stop_token()
        && cacheability::ocr_stop_requested()
    {
        token.note_unread_picture(page);
    }
}

fn measures_confidence(read: &ExtractedDocument) -> bool {
    let elements = read.ocr_elements.as_deref().unwrap_or_default();
    read.content.trim().is_empty() || elements.iter().any(OcrElement::has_recognition_confidence)
}
