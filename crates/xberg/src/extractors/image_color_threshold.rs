//! Retry standalone images whose colored backgrounds may hide text from global Otsu.

use super::ocr_page::OcrPage;
use super::{merge_primary_warnings_into_selected, usable_word_confidences};
use crate::cancellation::{CancellationToken, check_cancelled};
use crate::core::config::OcrConfig;
use crate::extractors::security::SecurityLimits;
use crate::types::{ExtractedDocument, OcrElementLevel};
use std::collections::HashMap;

const MAX_COLOR_PROBE_BYTES: usize = 8 * 1024 * 1024;
const MAX_PRIMARY_WORDS: usize = 80;
const CONFIDENT_WORD: f64 = 0.70;

fn has_colored_background(page: &OcrPage, limits: &SecurityLimits) -> bool {
    let limits = SecurityLimits {
        max_content_size: limits.max_content_size.min(MAX_COLOR_PROBE_BYTES),
        ..limits.clone()
    };
    match page {
        OcrPage::Encoded(bytes) => {
            let Ok(rgb) = crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(bytes, &limits)
            else {
                return false;
            };
            rgb_has_colored_background(rgb.as_raw())
        }
        // The probe's own decode is bounded by the same cap; a raster over it is never probed.
        OcrPage::Raster(raster) if raster.rgb().len() > limits.max_content_size => false,
        OcrPage::Raster(raster) => rgb_has_colored_background(raster.rgb()),
    }
}

fn rgb_has_colored_background(rgb: &[u8]) -> bool {
    let (mut colored, mut light, mut total) = (0, 0, 0);
    for &[red, green, blue] in rgb.as_chunks::<3>().0.iter().step_by(17) {
        let high = red.max(green).max(blue);
        let low = red.min(green).min(blue);
        colored += usize::from(low >= 100 && high - low >= 30);
        light += usize::from(low >= 240);
        total += 1;
    }
    total != 0 && colored * 100 >= total * 2 && light * 4 >= total
}

fn confident_words(result: &ExtractedDocument) -> HashMap<String, usize> {
    let mut words = HashMap::new();
    for element in result.ocr_elements.iter().flatten() {
        if element.level == OcrElementLevel::Word && element.confidence.recognition >= CONFIDENT_WORD {
            let word = element.text.trim_matches(|ch: char| !ch.is_alphanumeric());
            if !word.is_empty() {
                *words.entry(word.to_lowercase()).or_default() += 1;
            }
        }
    }
    words
}

fn improves(primary: &ExtractedDocument, candidate: &ExtractedDocument) -> bool {
    let primary = confident_words(primary);
    let candidate = confident_words(candidate);
    let before: usize = primary.values().sum();
    let after: usize = candidate.values().sum();
    after >= before + (before / 4).max(4)
        && primary
            .iter()
            .all(|(word, count)| candidate.get(word).copied().unwrap_or(0) >= *count)
}

pub(super) async fn retry(
    backend: Option<&crate::ocr::tesseract_backend::TesseractBackend>,
    page: impl Into<OcrPage>,
    mime_type: &str,
    (original, effective): (&OcrConfig, &OcrConfig),
    cancel: Option<&CancellationToken>,
    primary: ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    let stock_settings = original.tesseract_config.is_none() && original.preprocessing.is_none();
    let Some(backend) = backend.filter(|_| mime_type == "image/png" && stock_settings) else {
        return Ok(primary);
    };
    let page = page.into();
    let defaults = SecurityLimits::default();
    let limits = effective.security_limits.as_ref().unwrap_or(&defaults);
    retry_if_colored(
        cancel,
        || has_colored_background(&page, limits) && effective.admit_optional_read(),
        || async {
            let mut config = effective.clone();
            config
                .tesseract_config
                .get_or_insert_with(Default::default)
                .thresholding_method = 2;
            page.read(backend, &config).await
        },
        primary,
    )
    .await
}

async fn retry_if_colored(
    cancel: Option<&CancellationToken>,
    probe: impl FnOnce() -> bool,
    read: impl AsyncFnOnce() -> crate::Result<ExtractedDocument>,
    primary: ExtractedDocument,
) -> crate::Result<ExtractedDocument> {
    check_cancelled(cancel)?;
    if usable_word_confidences(&primary).len() > MAX_PRIMARY_WORDS {
        return Ok(primary);
    }
    let colored = probe();
    check_cancelled(cancel)?;
    if !colored {
        return Ok(primary);
    }
    let result = read().await;
    check_cancelled(cancel)?;
    match result {
        Ok(mut candidate) if improves(&primary, &candidate) => {
            merge_primary_warnings_into_selected(&primary, &mut candidate);
            Ok(candidate)
        }
        Err(error @ crate::XbergError::Cancelled) => Err(error),
        Err(error) => {
            tracing::warn!(%error, "Colored image OCR retry failed");
            let mut primary = primary;
            super::optional_read_failed(&mut primary.processing_warnings, "colored background", &error);
            Ok(primary)
        }
        Ok(_) => Ok(primary),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{OcrBoundingGeometry, OcrConfidence, OcrElement};

    fn document(text: &str) -> ExtractedDocument {
        ExtractedDocument {
            content: text.into(),
            ocr_elements: Some(
                text.split_whitespace()
                    .map(|word| OcrElement {
                        text: word.into(),
                        geometry: OcrBoundingGeometry::Rectangle {
                            left: 0,
                            top: 0,
                            width: 10,
                            height: 10,
                        },
                        confidence: OcrConfidence {
                            detection: None,
                            recognition: 0.95,
                        },
                        level: OcrElementLevel::Word,
                        rotation: None,
                        page_number: 1,
                        parent_id: None,
                        backend_metadata: Default::default(),
                    })
                    .collect(),
            ),
            ..Default::default()
        }
    }

    const CALENDAR: &[u8] = include_bytes!("../../tests/fixtures/ocr_color_calendar_2959.png");
    const KNOWN: &str = "Monday Tuesday Wednesday Thursday";

    #[tokio::test]
    async fn colored_probe_keeps_the_primary_when_more_words_displace_known_text() {
        for (candidate, expected) in [
            (KNOWN, KNOWN),
            ("Monday Harbor Dredge Quarry Ridge Library Hours Orchard Layout", KNOWN),
            (
                "Monday Tuesday Wednesday Thursday Harbor Dredge Quarry Ridge",
                "Monday Tuesday Wednesday Thursday Harbor Dredge Quarry Ridge",
            ),
        ] {
            let actual = retry_if_colored(
                None,
                || {
                    has_colored_background(
                        &OcrPage::from(bytes::Bytes::from_static(CALENDAR)),
                        &SecurityLimits::default(),
                    )
                },
                async || Ok(document(candidate)),
                document(KNOWN),
            )
            .await
            .unwrap();
            assert_eq!(actual.content, expected, "candidate: {candidate}");
        }
    }

    #[test]
    fn losing_one_confident_occurrence_rejects_the_candidate() {
        let primary = document("Monday Monday Tuesday Wednesday");
        let complete = document("Monday Monday Tuesday Wednesday Harbor Dredge Quarry Ridge");
        let one_missing = document("Monday Tuesday Wednesday Harbor Dredge Quarry Ridge Library");
        assert!(improves(&primary, &complete));
        assert!(!improves(&primary, &one_missing));
    }

    #[test]
    fn the_known_good_public_fixture_qualifies_for_the_color_probe() {
        let image = include_bytes!("../../tests/fixtures/ocr_color_library_2959.png");
        assert!(has_colored_background(
            &OcrPage::from(bytes::Bytes::from_static(image)),
            &SecurityLimits::default()
        ));
    }

    #[tokio::test]
    async fn cancellation_before_the_probe_prevents_all_retry_work() {
        let token = CancellationToken::new();
        token.cancel();
        let result = retry_if_colored(
            Some(&token),
            || panic!("cancelled before the color probe"),
            async || panic!("cancelled before OCR"),
            document(KNOWN),
        )
        .await;
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[tokio::test]
    async fn cancellation_during_the_probe_prevents_ocr() {
        let token = CancellationToken::new();
        let result = retry_if_colored(
            Some(&token),
            || {
                token.cancel();
                true
            },
            async || panic!("cancelled before OCR"),
            document(KNOWN),
        )
        .await;
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[tokio::test]
    async fn cancellation_during_ocr_discards_the_candidate() {
        let token = CancellationToken::new();
        let result = retry_if_colored(
            Some(&token),
            || true,
            async || {
                token.cancel();
                Ok(document("Monday Tuesday Wednesday Thursday Harbor Dredge Quarry Ridge"))
            },
            document(KNOWN),
        )
        .await;
        assert!(matches!(result, Err(crate::XbergError::Cancelled)));
    }

    #[tokio::test]
    async fn optional_retry_failure_on_a_colored_background_is_reported() {
        let read = async || Err(crate::XbergError::ocr("engine stopped at /private/model"));

        let selected = retry_if_colored(None, || true, read, document("alpha bravo"))
            .await
            .unwrap();

        assert_eq!(selected.content, "alpha bravo");
        assert_eq!(selected.processing_warnings.len(), 1);
        assert_eq!(
            selected.processing_warnings[0].message,
            "Optional OCR retry (colored background) failed (ocr); kept the first read."
        );
    }
}
