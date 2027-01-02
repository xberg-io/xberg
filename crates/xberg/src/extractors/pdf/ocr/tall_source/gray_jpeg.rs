use super::{
    Arc, Attempt, ExtractedDocument, ExtractionConfig, OcrBackend, OcrConfig, PdfDocument, RecognitionQuality,
    ReplacementCandidate, TextAccumulator, recover, should_replace_with_source_evidence,
};
use crate::core::config::OcrQualityThresholds;

pub(in crate::extractors::pdf::ocr) async fn recover_after_jpeg_render_failure(
    document: &PdfDocument,
    backend: &Arc<dyn OcrBackend>,
    config: &ExtractionConfig,
    ocr: &OcrConfig,
) -> crate::Result<Option<(ExtractedDocument, i32)>> {
    let attempt = Attempt::new(document, 0, None, config, ocr);
    let Some((recovered, strips)) = recover(&attempt, backend, ocr, &mut None).await? else {
        return Ok(None);
    };
    let thresholds = ocr.quality_thresholds.clone().unwrap_or_default();
    let candidate = ReplacementCandidate {
        recovered,
        page: 0,
        strips,
        pdf_frame: None,
    };
    let Some((accepted, psm)) = candidate.certify_fresh_jpeg(&thresholds) else {
        return Ok(None);
    };
    let mut result = ExtractedDocument::default();
    accepted.apply(&mut result, config);
    Ok(Some((result, psm)))
}

/// A measured source retry kept a raster, but the selected low-density read may
/// still have missed text. Charge that resident raster while certifying the JPEG.
pub(in crate::extractors::pdf::ocr) async fn try_replace_after_source_budget_retry(
    original: &mut ExtractedDocument,
    backend: &Arc<dyn OcrBackend>,
    config: &ExtractionConfig,
    ocr: &OcrConfig,
    document: &PdfDocument,
    (_, source, width, height): &super::super::rendering::EncodedPage,
) -> crate::Result<bool> {
    let raster = (*width, *height);
    if !reduced_read_has_unturned_frame(original, raster) {
        return Ok(false);
    }
    let thresholds = ocr.quality_thresholds.clone().unwrap_or_default();
    let Some(quality) = weak_primary_quality(original, &thresholds) else {
        return Ok(false);
    };
    let attempt = Attempt {
        read_width: None,
        ..Attempt::new(
            document,
            0,
            Some((raster.0, raster.1, source.retained_encoded_bytes())),
            config,
            ocr,
        )
    };
    let Some((recovered, strips)) = recover(&attempt, backend, ocr, &mut None).await? else {
        return Ok(false);
    };
    if std::env::var_os("XBERG_PROOF_6257_INVENTORY").is_some() {
        report_selected_words(original, raster);
        report_protected_inventory(&original.content, &quality, &recovered);
    }
    if !improves_reduced_read(&original.content, quality, &recovered, &thresholds) {
        return Ok(false);
    }
    let candidate = ReplacementCandidate {
        recovered,
        page: 0,
        strips,
        pdf_frame: Some(super::PdfReplacementFrame {
            raster,
            clear_tables_and_formulas: true,
        }),
    };
    let Some((accepted, psm)) = candidate.certify_fresh_jpeg(&thresholds) else {
        return Ok(false);
    };
    accepted.apply(original, config);
    crate::ocr_receipt::set_psm(&mut original.metadata.additional, psm);
    if let Some(receipt) = &mut original.ocr_read_receipt {
        receipt.psm = Some(psm);
    }
    Ok(true)
}

fn report_selected_words(original: &ExtractedDocument, raster: (u32, u32)) {
    use crate::types::OcrElementLevel;

    let receipt = original.ocr_read_receipt;
    let frame = receipt.and_then(|receipt| receipt.processed_size);
    let mut word_counter = 0;
    let mut low = 0;
    let mut high = 0;
    let mut unknown = 0;
    let mut numeric = 0;
    let mut frame_words = 0;
    for element in original.ocr_elements.iter().take(8192) {
        if element.level != OcrElementLevel::Word {
            continue;
        }
        word_counter += 1;
        numeric += usize::from(element.text.chars().any(char::is_numeric));
        let missing = element
            .backend_metadata
            .get("recognition_confidence_unavailable")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false);
        let confidence = element.confidence.recognition;
        if missing || !(0.0..=1.0).contains(&confidence) {
            unknown += 1;
        } else if confidence < 0.5 {
            low += 1;
        } else {
            high += 1;
        }
        let (x, y, w, h) = element.geometry.to_aabb();
        frame_words += usize::from(frame.is_some_and(|(width, height)| {
            w > 0
                && h > 0
                && x.checked_add(w).is_some_and(|right| right <= width)
                && y.checked_add(h).is_some_and(|bottom| bottom <= height)
        }));
    }
    let raw_blocks = original
        .ocr_internal_document
        .as_ref()
        .map_or(0, |raw| raw.elements.len());
    let (width, height) = frame.unwrap_or_default();
    let retained = crate::ocr_receipt::selected_word_count(original).map_or(-1, i64::from);
    eprintln!(
        "proof6257-inventory phase=selected elements={} capped={} word_elements={word_counter} low={low} nonlow={high} unknown={unknown} numeric={numeric} in_frame={frame_words} processed_width={width} processed_height={height} raster_width={} raster_height={} raw_blocks={raw_blocks} raw_frame={} retained={retained}",
        original.ocr_elements.len(),
        original.ocr_elements.len() > 8192,
        raster.0,
        raster.1,
        original.raw_ocr_source_frame.is_some(),
    );
}

fn report_protected_inventory(
    primary: &str,
    quality: &RecognitionQuality,
    recovered: &TextAccumulator,
) {
    use std::collections::BTreeMap;

    const MAX_TEXT_BYTES: usize = 256 * 1024;
    const MAX_TOKENS: usize = 8192;
    if primary.len() > MAX_TEXT_BYTES || recovered.text.len() > MAX_TEXT_BYTES {
        eprintln!("proof6257-inventory phase=bounded capped=true");
        return;
    }
    let primary_count = primary.split_whitespace().count();
    let source_count = recovered.text.split_whitespace().count();
    if primary_count > MAX_TOKENS || source_count > MAX_TOKENS {
        eprintln!("proof6257-inventory phase=bounded capped=true");
        return;
    }
    let every_word_is_weak =
        quality.low_confidence_words == quality.words && quality.words as usize == primary_count;
    let protected = primary
        .split_whitespace()
        .filter(|word| !every_word_is_weak || word.chars().any(char::is_numeric));
    let mut ordered_source = recovered.text.split_whitespace();
    let first_miss = protected.clone().position(|word| {
        !ordered_source
            .by_ref()
            .any(|source| source.eq_ignore_ascii_case(word))
    });
    let normalize = |word: &str| {
        word.trim_matches(|c: char| !c.is_alphanumeric())
            .to_ascii_lowercase()
    };
    let mut exact = BTreeMap::<String, usize>::new();
    let mut normalized = BTreeMap::<String, usize>::new();
    for token in recovered.text.split_whitespace() {
        *exact.entry(token.to_ascii_lowercase()).or_default() += 1;
        let key = normalize(token);
        if !key.is_empty() {
            *normalized.entry(key).or_default() += 1;
        }
    }
    let spend = |counts: &mut BTreeMap<String, usize>, key: String| {
        if let Some(count) = counts.get_mut(&key)
            && *count != 0
        {
            *count -= 1;
            return 1;
        }
        0
    };
    let (mut protected_count, mut number_only, mut mixed_number, mut alpha, mut marks) =
        (0, 0, 0, 0, 0);
    let (mut exact_matches, mut normalized_matches, mut normalized_numeric) = (0, 0, 0);
    let (mut stripped, mut first_miss_class) = (0, 0);
    for token in protected {
        let has_number = token.chars().any(char::is_numeric);
        let has_alpha = token.chars().any(char::is_alphabetic);
        let class = match (has_alpha, has_number) {
            (false, true) => {
                number_only += 1;
                1
            }
            (true, true) => {
                mixed_number += 1;
                2
            }
            (true, false) => {
                alpha += 1;
                3
            }
            (false, false) => {
                marks += 1;
                4
            }
        };
        if first_miss == Some(protected_count) {
            first_miss_class = class;
        }
        protected_count += 1;
        exact_matches += spend(&mut exact, token.to_ascii_lowercase());
        let key = normalize(token);
        stripped += usize::from(key.len() != token.len());
        let matched = spend(&mut normalized, key);
        normalized_matches += matched;
        if has_number {
            normalized_numeric += matched;
        }
    }
    let first_miss = first_miss.map_or(0, |ordinal| ordinal + 1);
    eprintln!(
        "proof6257-inventory phase=protected primary={primary_count} source={source_count} protected={protected_count} number={number_only} mixed_number={mixed_number} alpha={alpha} marks={marks} edge_stripped={stripped} first_miss={first_miss} first_miss_class={first_miss_class} exact={exact_matches} normalized={normalized_matches} normalized_numeric={normalized_numeric} all_weak={every_word_is_weak} selected_count={} selected_low={} strip_count={}",
        quality.words, quality.low_confidence_words, recovered.words,
    );
}

fn weak_primary_quality(original: &ExtractedDocument, thresholds: &OcrQualityThresholds) -> Option<RecognitionQuality> {
    let psm = original.ocr_read_receipt?.psm?;
    let quality = RecognitionQuality::from_result_with_psm(original, Some(psm))?;
    (crate::ocr_receipt::selected_word_count(original) == Some(quality.words)
        && quality.mean_confidence < thresholds.min_ocr_mean_confidence)
        .then_some(quality)
}

fn improves_reduced_read(
    primary: &str,
    quality: RecognitionQuality,
    recovered: &TextAccumulator,
    thresholds: &OcrQualityThresholds,
) -> bool {
    let primary_words = primary.split_whitespace();
    let every_word_is_weak =
        quality.low_confidence_words == quality.words && quality.words as usize == primary_words.clone().count();
    // Aggregate confidence cannot identify which occurrences were trustworthy
    // on a mixed read. Keep all of them unless every occurrence scored low.
    let mut source_words = recovered.text.split_whitespace();
    primary_words
        .filter(|word| !every_word_is_weak || word.chars().any(char::is_numeric))
        .all(|word| source_words.by_ref().any(|source| source.eq_ignore_ascii_case(word)))
        && should_replace_with_source_evidence(primary, quality, recovered, thresholds, true)
}

fn reduced_read_has_unturned_frame(original: &ExtractedDocument, (width, height): (u32, u32)) -> bool {
    original.raw_ocr_source_frame.is_none()
        && original.metadata.image_preprocessing.as_ref().is_some_and(|metadata| {
            let input: (usize, usize) = metadata.original_dimensions.into();
            input == (width as usize, height as usize)
                && super::super::rendering::read_is_from_an_illegible_render(metadata)
        })
        && original.ocr_read_receipt.is_some_and(|receipt| {
            receipt.backend_rotation == crate::ocr_receipt::OcrBackendRotation::Unturned
                && receipt.processed_size.is_some_and(|(read_width, read_height)| {
                    (1..=width).contains(&read_width)
                        && (1..=height).contains(&read_height)
                        && super::read_geometry::select_read_width(original, (width, height)) == Some(read_width)
                })
        })
}

#[cfg(test)]
mod tests {
    use super::super::certify;
    use super::PdfDocument;

    #[test]
    fn more_certified_strip_words_cannot_spend_a_primary_anchor_twice() {
        use super::{OcrQualityThresholds, RecognitionQuality, ReplacementCandidate, TextAccumulator};

        let thresholds = OcrQualityThresholds::default();
        let recovered = |text: &str, psm| TextAccumulator {
            psm: Some(psm),
            text: text.into(),
            words: text.split_whitespace().count() as u32,
            confidence_sum: 95.0 * text.split_whitespace().count() as f64,
            lowest_strip_confidence: 95.0,
            complete_source_rows: true,
            ..Default::default()
        };
        let quality = |low_confidence_words| RecognitionQuality {
            psm: 11,
            words: 2,
            mean_confidence: if low_confidence_words == 2 { 30.0 } else { 55.0 },
            low_confidence_words,
            dictionary_invalid: 0.2,
        };
        let mixed = "Depot Depot";
        let missing_repeat = "The Depot closes after lunch";
        assert!(
            ReplacementCandidate {
                recovered: recovered(missing_repeat, 11),
                page: 0,
                strips: 2,
                pdf_frame: None,
            }
            .certify_fresh_jpeg(&thresholds)
            .is_some()
        );
        assert!(!super::improves_reduced_read(
            mixed,
            quality(1),
            &recovered(missing_repeat, 11),
            &thresholds
        ));
        let keeps_both = "The depot closes after the second Depot shift";
        assert!(super::improves_reduced_read(
            mixed,
            quality(1),
            &recovered(keeps_both, 11),
            &thresholds
        ));
        assert!(!super::improves_reduced_read(
            mixed,
            quality(1),
            &recovered(keeps_both, 6),
            &thresholds
        ));
        assert!(super::improves_reduced_read(
            "zx yu",
            quality(2),
            &recovered(keeps_both, 11),
            &thresholds
        ));
        assert!(!super::improves_reduced_read(
            "zx 12",
            quality(2),
            &recovered(keeps_both, 11),
            &thresholds
        ));
    }

    #[test]
    fn reduced_jpeg_does_not_retry_a_strong_or_unproven_primary() {
        use crate::ocr_receipt::{OcrReadReceipt, RetainedWordCount};

        let mut read = super::ExtractedDocument::default();
        read.ocr_read_receipt = Some(OcrReadReceipt {
            psm: Some(11),
            ..Default::default()
        });
        read.metadata.additional.extend([
            ("word_count".into(), 2.into()),
            ("mean_text_conf".into(), 93.into()),
            ("low_conf_word_count".into(), 0.into()),
            (super::super::DICTIONARY_INVALID.into(), 0.0.into()),
        ]);
        let thresholds = super::OcrQualityThresholds::default();
        assert!(super::weak_primary_quality(&read, &thresholds).is_none());
        read.metadata.additional.insert("mean_text_conf".into(), 55.into());
        assert!(super::weak_primary_quality(&read, &thresholds).is_some());
        read.ocr_read_receipt = Some(OcrReadReceipt {
            psm: Some(11),
            retained_word_count: RetainedWordCount::Recorded(None),
            ..Default::default()
        });
        assert!(super::weak_primary_quality(&read, &thresholds).is_none());
        read.ocr_read_receipt = Some(OcrReadReceipt::default());
        assert!(super::weak_primary_quality(&read, &thresholds).is_none());
    }

    #[test]
    fn reduced_jpeg_requires_a_known_unturned_low_density_read() {
        use crate::ocr_receipt::{OcrBackendRotation, OcrReadReceipt};
        use crate::types::{ExtractedDocument, ImagePreprocessingMetadata};

        let mut read = ExtractedDocument::default();
        read.metadata.image_preprocessing = Some(ImagePreprocessingMetadata {
            original_dimensions: (640, 5920).into(),
            original_dpi: (74.0, 74.0).into(),
            target_dpi: 150,
            scale_factor: 0.75,
            auto_adjusted: false,
            final_dpi: 55,
            new_dimensions: Some((480, 4440).into()),
            resample_method: "LANCZOS3".into(),
            dimension_clamped: false,
            calculated_dpi: None,
            skipped_resize: false,
            resize_error: None,
        });
        let raster = (640, 5920);
        assert!(!super::reduced_read_has_unturned_frame(&read, raster));
        let receipt = OcrReadReceipt {
            backend_rotation: OcrBackendRotation::Unturned,
            processed_size: Some((480, 4440)),
            ..Default::default()
        };
        read.ocr_read_receipt = Some(receipt);
        assert!(super::reduced_read_has_unturned_frame(&read, raster));
        assert!(!super::reduced_read_has_unturned_frame(&read, (800, 7400)));
        for backend_rotation in [
            OcrBackendRotation::HalfTurn,
            OcrBackendRotation::Undone,
            OcrBackendRotation::Unrecorded,
        ] {
            read.ocr_read_receipt = Some(OcrReadReceipt {
                backend_rotation,
                ..receipt
            });
            assert!(!super::reduced_read_has_unturned_frame(&read, raster));
        }
        read.ocr_read_receipt = Some(OcrReadReceipt {
            processed_size: Some((480, 4000)),
            ..receipt
        });
        assert!(!super::reduced_read_has_unturned_frame(&read, raster));
        read.ocr_read_receipt = Some(receipt);
        read.metadata.image_preprocessing.as_mut().unwrap().final_dpi = 110;
        assert!(!super::reduced_read_has_unturned_frame(&read, raster));
    }

    #[test]
    fn reduced_jpeg_charges_retained_raster_before_admitting_strips() {
        use super::super::{FIXED_WORK_BYTES, TILE_BYTES_PER_PIXEL, prepare};
        use super::{Attempt, ExtractionConfig, OcrConfig};

        const JPEG: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/repros/tall-scan-strips/jpeg-tall.pdf"
        ));
        let document = PdfDocument::from_bytes(JPEG.to_vec()).unwrap();
        let config = ExtractionConfig::default();
        let ocr = OcrConfig::default();
        let raster = (629, 5920);
        let mut attempt = Attempt {
            read_width: None,
            byte_limit: 100 * 1024 * 1024,
            ..Attempt::new(&document, 0, Some((raster.0, raster.1, 0)), &config, &ocr)
        };
        let plan = prepare(&attempt, || false, &mut None).expect("retained RGB raster and JPEG strips fit");
        assert!(!plan.ink_rows.is_empty());
        assert!(plan.rows.len() >= 2);
        let decoded_bytes = raster.0 as usize * raster.1 as usize * 4;
        let largest_tile = plan.rows.iter().map(|rows| rows.len()).max().unwrap();
        assert!(
            decoded_bytes
                + FIXED_WORK_BYTES
                + plan.source.retained_bytes
                + largest_tile * plan.source.width as usize * TILE_BYTES_PER_PIXEL
                <= attempt.byte_limit
        );
        drop(plan);
        attempt.raster = Some((raster.0, raster.1, 82 * 1024 * 1024));
        assert!(prepare(&attempt, || false, &mut None).is_none());
    }

    #[test]
    fn gray_jpeg_certificate_requires_exact_full_page_paint_codec_and_budget() {
        use lopdf::{Document, Object, Stream};

        const JPEG: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/repros/tall-scan-strips/jpeg-tall.pdf"
        ));
        const LIMIT: usize = 100 * 1024 * 1024;
        let source = PdfDocument::from_bytes(JPEG.to_vec()).unwrap();
        let recovered = certify(&source, 0, None, LIMIT, &mut None).expect("certified original JPEG");
        assert_eq!((recovered.width, recovered.height, recovered.dpi), (1275, 12000, 150.0));
        assert_eq!(recovered.samples.len(), 1275 * 12000);
        assert!(certify(&source, 0, None, 16 * 1024 * 1024, &mut None).is_none());
        for (key, value) in [
            ("Mask", Object::Array(vec![0.into(), 0.into()])),
            ("Filter", Object::Name(b"FlateDecode".to_vec())),
            ("Width", Object::Integer(1276)),
        ] {
            let mut edited = Document::load_mem(JPEG).unwrap();
            let image = edited.get_object_mut((5, 0)).unwrap().as_stream_mut().unwrap();
            image.dict.set(key, value);
            let mut bytes = Vec::new();
            edited.save_to(&mut bytes).unwrap();
            let pdf = PdfDocument::from_bytes(bytes).unwrap();
            assert!(
                certify(&pdf, 0, None, LIMIT, &mut None).is_none(),
                "{key} must refuse projection"
            );
        }
        let mut edited = Document::load_mem(JPEG).unwrap();
        let image = edited.get_object_mut((5, 0)).unwrap().as_stream_mut().unwrap();
        image.dict.set("Width", 1280);
        image.dict.set("Height", 12047);
        let mut bytes = Vec::new();
        edited.save_to(&mut bytes).unwrap();
        let pdf = PdfDocument::from_bytes(bytes).unwrap();
        assert!(
            certify(&pdf, 0, None, LIMIT, &mut None).is_none(),
            "JPEG header must match PDF dimensions"
        );

        let mut edited = Document::load_mem(JPEG).unwrap();
        let content = edited.get_object_mut((4, 0)).unwrap();
        *content = Object::Stream(Stream::new(
            Default::default(),
            b"q 612 0 0 5760 0 0 cm /Scan Do Q 0 0 3 3 re f".to_vec(),
        ));
        let mut bytes = Vec::new();
        edited.save_to(&mut bytes).unwrap();
        let pdf = PdfDocument::from_bytes(bytes).unwrap();
        assert!(
            certify(&pdf, 0, None, LIMIT, &mut None).is_none(),
            "additional paint must refuse projection"
        );
    }

    #[test]
    fn rgb_jpeg_certificate_decodes_luma_samples() {
        const JPEG: &[u8] = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../fixtures/repros/large-scan-4991/scan.pdf"
        ));
        let source = PdfDocument::from_bytes(JPEG.to_vec()).unwrap();
        let recovered = certify(&source, 0, None, 100 * 1024 * 1024, &mut None).expect("certified RGB JPEG");
        assert_eq!((recovered.width, recovered.height, recovered.dpi), (3300, 5100, 300.0));
        assert_eq!(recovered.samples.len(), 3300 * 5100);
        assert!(
            super::super::certify_source(
                &source,
                0,
                super::super::SourceImageRead::ReducedGrayJpeg,
                100 * 1024 * 1024,
                &mut None,
            )
            .is_none()
        );
        assert!(recovered.samples.iter().any(|sample| *sample < 100));
        assert!(recovered.samples.iter().any(|sample| *sample >= 240));
    }
}
