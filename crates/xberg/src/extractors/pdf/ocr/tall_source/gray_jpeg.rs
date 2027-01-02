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
    let proof = std::env::var_os("XBERG_PROOF_6257_PRODUCT").is_some();
    let frame_ok = reduced_read_has_unturned_frame(original, raster);
    if proof {
        let receipt = original.ocr_read_receipt;
        let (processed_width, processed_height) = receipt.and_then(|read| read.processed_size).unwrap_or_default();
        let prep = original.metadata.image_preprocessing.as_ref();
        eprintln!(
            "proof6257-product phase=frame accepted={} raw={} receipt={} turned={} processed_width={} processed_height={} input_match={} preproc={} final_dpi={} psm={} selected_words={}",
            frame_ok, original.raw_ocr_source_frame.is_some(), receipt.is_some(),
            receipt.is_some_and(|read| read.backend_rotation != crate::ocr_receipt::OcrBackendRotation::Unturned),
            processed_width, processed_height,
            prep.is_some_and(|meta| (meta.original_dimensions.width, meta.original_dimensions.height) == (*width as usize, *height as usize)),
            prep.is_some(), prep.map_or(0, |meta| meta.final_dpi), receipt.and_then(|read| read.psm).unwrap_or(-1),
            crate::ocr_receipt::selected_word_count(original).map_or(-1, i64::from),
        );
    }
    if !frame_ok {
        return Ok(false);
    }
    let thresholds = ocr.quality_thresholds.clone().unwrap_or_default();
    let quality = weak_primary_quality(original, &thresholds);
    if proof {
        let available = original.ocr_read_receipt.and_then(|read| read.psm)
            .and_then(|psm| RecognitionQuality::from_result_with_psm(original, Some(psm)));
        eprintln!(
            "proof6257-product phase=primary accepted={} complete={} words={} mean_x10={} low_words={} threshold_x10={}",
            quality.is_some(), available.is_some(),
            available.as_ref().map_or(0, |read| read.words),
            available.as_ref().map_or(0, |read| (read.mean_confidence * 10.0).round() as u32),
            available.as_ref().map_or(0, |read| read.low_confidence_words),
            (thresholds.min_ocr_mean_confidence * 10.0).round() as u32,
        );
    }
    let Some(quality) = quality else {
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
    if proof {
        eprintln!(
            "proof6257-product phase=strip_result strips={} words={} psm={} rows_certified={} mean_x10={} low_words={} weakest_strip_x10={} dictionary_x1000={}",
            strips, recovered.words, recovered.psm.unwrap_or(-1), recovered.complete_source_rows,
            (recovered.confidence_sum * 10.0 / f64::from(recovered.words.max(1))).round() as u32,
            recovered.low_confidence_words, (recovered.lowest_strip_confidence * 10.0).round() as u32,
            (recovered.worst_dictionary_invalid * 1000.0).round() as u32,
        );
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
    let certified = candidate.certify_fresh_jpeg(&thresholds);
    if proof {
        eprintln!("proof6257-product phase=final_certificate accepted={}", certified.is_some());
    }
    let Some((accepted, psm)) = certified else {
        return Ok(false);
    };
    accepted.apply(original, config);
    crate::ocr_receipt::set_psm(&mut original.metadata.additional, psm);
    if let Some(receipt) = &mut original.ocr_read_receipt {
        receipt.psm = Some(psm);
    }
    Ok(true)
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
    let mut protected_count = 0;
    let mut matched_count = 0;
    let same_psm = recovered.psm == Some(quality.psm);
    let more_words = recovered.words > quality.words;
    let higher_mean = recovered.confidence_sum > quality.mean_confidence * f64::from(recovered.words);
    let low_ratio_ok = u64::from(recovered.low_confidence_words) * u64::from(quality.words)
        <= u64::from(quality.low_confidence_words) * u64::from(recovered.words);
    for word in primary_words.filter(|word| !every_word_is_weak || word.chars().any(char::is_numeric)) {
        protected_count += 1;
        if source_words.by_ref().any(|source| source.eq_ignore_ascii_case(word)) {
            matched_count += 1;
        }
    }
    let comparison = should_replace_with_source_evidence(primary, quality, recovered, thresholds, true);
    if std::env::var_os("XBERG_PROOF_6257_PRODUCT").is_some() {
        eprintln!(
            "proof6257-product phase=comparison all_weak={} protected={} matched={} psm_match={} gain={} higher_mean={} low_ratio={} compare={}",
            every_word_is_weak, protected_count, matched_count, same_psm, more_words, higher_mean, low_ratio_ok, comparison,
        );
    }
    protected_count == matched_count && comparison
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
