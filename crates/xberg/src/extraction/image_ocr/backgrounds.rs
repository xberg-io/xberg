//! More reads of a transparent picture whose visible ink mixes dark and light colours.
//!
//! The first read is on grey, the one background that shows both inks. Grey lowers the contrast of each,
//! so white and black each show words that grey loses. `content_backgrounds` names the backgrounds.
//! The added reads only add words: the first read stands as it is. No read sees the colour hidden under a fully
//! transparent pixel.
//!
//! The added reads join one after the other. Where the first read is empty and white and black
//! disagree, white joins first and black joins too only when the engine is surer of it: the rule for a
//! word at a place of the first read holds for a word that white added. ~keep

use bytes::Bytes;

use super::read_union::join_background_read;
use crate::core::config::OcrConfig;
use crate::core::extractor::cacheability;
use crate::extraction::image_decode::{MixedInkPicture, picture_for_ocr};
use crate::extractors::image::optional_read_failed;
use crate::extractors::security::SecurityLimits;
use crate::types::{ExtractedDocument, OcrElement};

/// How often a running read asks whether the time limit stopped the extraction.
#[cfg(not(target_arch = "wasm32"))]
const STOP_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// Ask for word elements with their places and confidence, which the union needs.
/// The caller's own element settings apply to the published result.
pub(crate) fn ask_for_words(config: &mut OcrConfig) {
    config.element_config = Some(super::word_elements());
}

/// One picture for OCR, with the reads on other backgrounds that its ink asks for. Every route that
/// reads an embedded picture goes through [`first`](Self::first) and then [`add_others`](Self::add_others).
pub(crate) struct PictureReads {
    first: Bytes,
    mixed_ink: Option<MixedInkPicture>,
}

impl PictureReads {
    pub(crate) fn new(data: &Bytes, limits: &SecurityLimits) -> Self {
        let (first, mixed_ink) = picture_for_ocr(data, limits);
        Self { first, mixed_ink }
    }

    /// Whether the picture is read on other backgrounds too. The config of every read must then ask for
    /// word elements, see [`ask_for_words`].
    pub(crate) fn has_others(&self) -> bool {
        self.mixed_ink.is_some()
    }

    /// The bytes of the first read, for another read of the same rendering.
    pub(crate) fn first_bytes(&self) -> &Bytes {
        &self.first
    }

    /// The first read, of a picture on `page`. A picture that the time limit leaves unread is recorded.
    pub(crate) async fn first<Fut>(
        &self,
        page: Option<u32>,
        read: impl FnOnce(Bytes) -> Fut,
    ) -> crate::Result<ExtractedDocument>
    where
        Fut: Future<Output = crate::Result<ExtractedDocument>>,
    {
        let result = read(self.first.clone()).await;
        note_an_unread_picture(&result, page);
        result
    }

    /// Read the picture on each other background, and add to `result` the sure words that it lacks.
    /// Nothing of `result` is removed.
    ///
    /// An engine that reports no confidence is not asked again, unless it found nothing: nothing would
    /// keep its misreads out. A read that fails or meets the time limit adds nothing and keeps the
    /// extraction out of the cache: its text is not the complete one. A failed read is also named
    /// in the warnings of `result`.
    ///
    /// Call this after the other reads of the picture, because the time limit can drop only these.
    pub(crate) async fn add_others<F, Fut>(self, result: &mut crate::Result<ExtractedDocument>, read: F)
    where
        F: Fn(Bytes) -> Fut,
        Fut: Future<Output = crate::Result<ExtractedDocument>>,
    {
        let (Ok(kept), Some(picture)) = (result.as_mut(), self.mixed_ink) else {
            return;
        };
        if !measures_confidence(kept) {
            return;
        }
        for &background in picture.other_backgrounds {
            // A read that does not start encodes nothing. ~keep
            let read_on_background = async {
                match picture.on(background) {
                    Some(bytes) => Some(read(bytes).await),
                    None => None,
                }
            };
            match before_a_stop(read_on_background).await {
                AddedRead::Ended(Some(Ok(other))) => join_background_read(kept, &other),
                AddedRead::Ended(Some(Err(crate::XbergError::Cancelled))) => cacheability::invalidate_current(),
                AddedRead::Ended(Some(Err(error))) => {
                    tracing::debug!(%error, "OCR of a transparent picture on another background failed");
                    optional_read_failed(&mut kept.processing_warnings, "background", &error);
                }
                AddedRead::Ended(None) => cacheability::invalidate_current(),
                AddedRead::TimeLimit => {
                    cacheability::invalidate_current();
                    tracing::warn!("The time limit left out an OCR read of a transparent picture");
                    return;
                }
                // The extraction ends with the error of the cancellation. ~keep
                AddedRead::Cancelled => return,
            }
        }
    }
}

/// How an added read ended. On wasm32 nothing stops one.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
enum AddedRead<R> {
    Ended(R),
    TimeLimit,
    Cancelled,
}

/// Run `read` unless the extraction is stopped before or during it.
///
/// The mark asks the timeout wrapper for its grace period, as a page loop does, so the extraction
/// returns the reads it has in place of the timeout error.
///
/// A limit that is reached before the read starts is not recorded as overtaking it: this read did not
/// open the grace period, so it does not decide whether the extraction ends with the timeout error.
async fn before_a_stop<R>(read: impl Future<Output = R>) -> AddedRead<R> {
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(token) = cacheability::ocr_stop_token() {
        if token.is_cancelled() {
            return AddedRead::Cancelled;
        }
        if cacheability::ocr_stop_requested() {
            return AddedRead::TimeLimit;
        }
        let grace = token.enter_page_loop();
        let stopped = async {
            while !token.stop_requested() {
                tokio::time::sleep(STOP_POLL).await;
            }
        };
        let output = tokio::select! {
            output = read => AddedRead::Ended(output),
            () = stopped => AddedRead::TimeLimit,
        };
        drop(grace);
        if token.stop_requested() {
            token.note_background_read_overtaken();
        }
        return output;
    }
    AddedRead::Ended(read.await)
}

/// Record a picture of `page` that the time limit left unread: its first read failed, and the limit
/// was reached. A picture that has its first read loses at most reads that add to it, so call this after
/// the first read only.
fn note_an_unread_picture(first: &crate::Result<ExtractedDocument>, page: Option<u32>) {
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
