use super::*;

/// Supporting unit test for the ink sentinel (not a regression test -- the function is
/// new in #1444). Pins the two contracts the guard depends on: an all-white raster reads
/// as blank, and a raster carrying even a small mark does not.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn page_raster_is_blank_distinguishes_an_empty_raster_from_an_inked_one() {
    fn encode_png(img: &image::RgbImage) -> Vec<u8> {
        use image::ImageEncoder;
        let mut out = std::io::Cursor::new(Vec::new());
        image::codecs::png::PngEncoder::new(&mut out)
            .write_image(img, img.width(), img.height(), image::ColorType::Rgb8.into())
            .expect("PNG encode must succeed");
        out.into_inner()
    }

    let white = image::RgbImage::from_pixel(400, 500, image::Rgb([255; 3]));
    let limits = crate::extractors::security::SecurityLimits::default();
    assert!(page_raster_is_blank(&encode_png(&white), &limits));

    let mut inked = white.clone();
    for y in 100..140 {
        for x in 100..140 {
            inked.put_pixel(x, y, image::Rgb([0; 3]));
        }
    }
    assert!(!page_raster_is_blank(&encode_png(&inked), &limits));

    // A short answer over an inked raster is a real (if terse) transcription and must
    // not be escalated; over a blank one it is a description of blankness.
    assert!(!page_needs_xobject_fallback("Invoice 4471", &encode_png(&inked), &limits).needs_fallback);
    assert!(page_needs_xobject_fallback("The image is entirely blank.", &encode_png(&white), &limits).needs_fallback);

    // GH#1826: the retry also fires for a page whose raster drew perfectly but whose OCR
    // read nothing, and the warning must not blame the rasterizer then. The trigger
    // reports the raster verdict separately so the two cases can be told apart.
    let blank_text_over_a_drawn_page = page_needs_xobject_fallback("", &encode_png(&inked), &limits);
    assert!(
        blank_text_over_a_drawn_page.needs_fallback,
        "blank OCR text must still escalate to the embedded-image retry"
    );
    assert!(
        !blank_text_over_a_drawn_page.draw_failed,
        "the raster carries ink, so the rasterizer did draw this page's images"
    );
    assert!(
        page_needs_xobject_fallback("", &encode_png(&white), &limits).draw_failed,
        "an all-white raster is a genuine draw failure"
    );
}

/// GH#1826: the warning must name the cause the trigger actually measured.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn xobject_fallback_warning_blames_the_rasterizer_only_when_the_raster_was_blank() {
    assert_eq!(
        xobject_fallback_warning(0, 2, false).message.as_ref(),
        "Page 1 contains 2 image XObject(s) but OCR returned no usable text; OCR was retried \
             on the embedded image bytes."
    );
    assert_eq!(
        xobject_fallback_warning(0, 2, true).message.as_ref(),
        "Page 1 rendered blank but contains 2 image XObject(s) the PDF rasterizer could not \
             draw; OCR was retried on the embedded image bytes."
    );
}

/// GH#1826: the retry fires for a page carrying up to `MAX_INK_PROBE_TEXT_CHARS` of real
/// text, so adopting its output on non-emptiness alone let one character of noise overwrite
/// text the page OCR had already read.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn xobject_retry_text_is_adopted_only_when_it_reads_more_than_the_page_did() {
    assert!(!should_adopt_xobject_retry_text("Invoice 4471 total due", ""));
    assert!(!should_adopt_xobject_retry_text("Invoice 4471 total due", "x"));
    assert!(should_adopt_xobject_retry_text("", "Invoice 4471 total due"));
    assert!(should_adopt_xobject_retry_text(
        "Inv 447",
        "Invoice 4471 total due $500"
    ));
}

/// Tesseract-shaped input: a calibrated `Legibility` scale with an in-range raw mean.
/// The upstream mean is an integer percent, so 0.85 is exactly representable and an
/// exact `assert_eq!` (rather than an epsilon comparison) is valid here.
#[cfg(feature = "ocr")]
#[test]
fn page_ocr_confidence_normalizes_legibility_score_by_scale_max() {
    let semantics = crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 };
    let result = page_ocr_confidence(semantics, Some(85.0), 120, "tesseract").unwrap();
    assert_eq!(result.score, Some(0.85));
    assert_eq!(result.word_count, 120);
    assert_eq!(result.backend, "tesseract");
}

/// `Uncalibrated` semantics never yield a score, no matter what raw number is reported,
/// but the caller must still learn the page was OCR'd and by which backend.
#[cfg(feature = "ocr")]
#[test]
fn page_ocr_confidence_is_none_for_uncalibrated_semantics_but_keeps_word_count() {
    let result = page_ocr_confidence(
        crate::plugins::ConfidenceSemantics::Uncalibrated,
        Some(0.93),
        42,
        "sceptre",
    )
    .unwrap();
    assert!(result.score.is_none());
    assert_eq!(result.word_count, 42);
    assert_eq!(result.backend, "sceptre");
}

/// `None` semantics (no page-level confidence reported at all) never yield a score.
#[cfg(feature = "ocr")]
#[test]
fn page_ocr_confidence_is_none_for_none_semantics() {
    let result = page_ocr_confidence(crate::plugins::ConfidenceSemantics::None, Some(0.5), 10, "paddle").unwrap();
    assert!(result.score.is_none());
}

/// A missing raw mean (no words to average over) must yield `score: None`, never a
/// substituted `Some(0.0)` -- zero words and zero confidence are different facts.
#[cfg(feature = "ocr")]
#[test]
fn page_ocr_confidence_is_none_not_zero_when_raw_confidence_is_missing() {
    let semantics = crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 };
    let result = page_ocr_confidence(semantics, None, 0, "tesseract").unwrap();
    assert!(result.score.is_none());
    assert_ne!(result.score, Some(0.0));
}

/// A non-positive `scale_max` must not divide into NaN or infinity; it is treated as
/// having no calibrated scale, same as `Uncalibrated`.
#[cfg(feature = "ocr")]
#[test]
fn page_ocr_confidence_is_none_when_scale_max_is_non_positive() {
    let semantics = crate::plugins::ConfidenceSemantics::Legibility { scale_max: 0.0 };
    let result = page_ocr_confidence(semantics, Some(50.0), 30, "tesseract").unwrap();
    assert!(result.score.is_none());
}

/// A raw value above `scale_max` is clamped to exactly `1.0`, not left over-range.
#[cfg(feature = "ocr")]
#[test]
fn page_ocr_confidence_clamps_raw_value_above_scale_max_to_one() {
    let semantics = crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 };
    let result = page_ocr_confidence(semantics, Some(105.0), 5, "tesseract").unwrap();
    assert_eq!(result.score, Some(1.0));
}

/// Survivor-bias pin: a tiny `word_count` must not be hidden behind a confident-looking
/// score. The score is computed exactly as for a large sample, but `word_count` still
/// reports the true (small) sample size so a caller can discount it accordingly.
#[cfg(feature = "ocr")]
#[test]
fn page_ocr_confidence_preserves_tiny_word_count_alongside_a_high_score() {
    let semantics = crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 };
    let result = page_ocr_confidence(semantics, Some(94.0), 3, "tesseract").unwrap();
    assert_eq!(result.score, Some(0.94));
    assert_eq!(result.word_count, 3);
}

/// GH#1584: `VlmFallbackPolicy::OnLowQuality { quality_threshold }` does not gate on
/// `PageOcrConfidence.score` -- the value a caller actually sees on `PageContent`. The
/// pipeline accept decision (`score >= pipeline.quality_thresholds.pipeline_min_quality`
/// in `run_ocr_pipeline_for_page`) compares `pipeline_stage_score`, a 0.7/0.3 blend of
/// text-shape quality and confidence -- so a page whose reported confidence is clearly
/// below the configured threshold can still be *accepted* (no VLM fallback) once clean
/// prose pulls the blended score back up. This pins that exact mismatch: the same raw
/// confidence (0.55) that reports as `PageOcrConfidence.score: Some(0.55)` -- below the
/// reporter's 0.6 threshold -- clears `pipeline_min_quality = 0.6` once blended with a
/// high text-shape score, so the page is wrongly treated as good enough. ~keep
#[cfg(feature = "ocr")]
#[test]
fn pipeline_accept_score_is_not_the_same_quantity_as_page_ocr_confidence() {
    let quality_threshold = 0.6;
    let raw_confidence = 55.0; // 0.55 on a 0-1 scale once normalized below.
    let semantics = crate::plugins::ConfidenceSemantics::Legibility { scale_max: 100.0 };

    let reported = page_ocr_confidence(semantics, Some(raw_confidence), 40, "tesseract").unwrap();
    assert_eq!(
        reported.score,
        Some(0.55),
        "the confidence PageOcrConfidence reports to the caller"
    );
    assert!(
        reported.score.unwrap() < quality_threshold,
        "a caller reading PageOcrConfidence.score alone would expect this page to fall back to VLM"
    );

    let text = "This is a well-formed sentence with proper words and clean structure throughout.";
    let text_score = compute_quality_score(text, &t());
    let normalized_confidence = raw_confidence / 100.0;
    let accept_score = pipeline_stage_score(text_score, Some(normalized_confidence));

    assert!(
        accept_score >= quality_threshold,
        "expected the blended pipeline score ({accept_score}) to clear the threshold \
             ({quality_threshold}) even though the reported confidence ({normalized_confidence}) \
             does not -- this is the root cause of GH#1584's 'vlm fallback does not trigger'"
    );
}

#[cfg(all(feature = "ocr", feature = "pdf", feature = "tokio-runtime"))]
#[tokio::test]
#[serial_test::serial]
async fn failed_later_ocr_batch_discards_earlier_render_warnings() {
    use crate::core::config::{ConcurrencyConfig, OcrConfig};
    use crate::extractors::security::SecurityLimits;
    use crate::pdf::render::{record_render_warning, take_xberg_native_pdf_render_warnings};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let pdf = two_page_pdf_second_page_rotated(90);
    let calls = Arc::new(AtomicUsize::new(0));
    let backend = Arc::new(CountingOcrBackend { calls: calls.clone() });
    crate::plugins::register_ocr_backend(backend).unwrap();
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "cancel-counting-backend".to_string(),
            ..Default::default()
        }),
        concurrency: Some(ConcurrencyConfig {
            max_threads: Some(1),
            max_concurrent_ocr: None,
        }),
        security_limits: Some(SecurityLimits {
            max_content_size: 256 * 1024 + 6 * 12,
            ..Default::default()
        }),
        ..Default::default()
    };
    record_render_warning(crate::core::diagnostics::warning("outside-request", "external warning"));

    let run_ocr = async |pdf: &[u8]| {
        extract_with_ocr(
            Some(&bytes::Bytes::copy_from_slice(pdf)),
            None,
            #[cfg(feature = "layout-detection")]
            None,
            &config,
            None,
        )
        .await
    };
    let failed = run_ocr(&pdf).await;
    let failed_call_count = calls.load(Ordering::SeqCst);
    let failed_warnings = take_xberg_native_pdf_render_warnings();
    let single_page = crate::pdf::render::build_minimal_pdf_with_mediabox(100.0, 200.0);
    let succeeded = run_ocr(&single_page).await;
    let success_warnings = take_xberg_native_pdf_render_warnings();
    crate::plugins::unregister_ocr_backend("cancel-counting-backend").unwrap();

    let error = failed.expect_err("rotating the second page must exceed the budget");
    assert!(
        error.to_string().contains("security_limits.max_content_size"),
        "{error}"
    );
    assert_eq!(failed_call_count, 1, "the first batch must reach OCR");
    assert_eq!(
        failed_warnings.len(),
        1,
        "only the external warning may remain: {failed_warnings:?}"
    );
    assert_eq!(failed_warnings[0].source, "outside-request");
    assert_eq!(failed_warnings[0].message, "external warning");
    succeeded.expect("the unrotated page must OCR within the limit");
    assert_eq!(success_warnings.len(), 1);
    assert_eq!(success_warnings[0].source, "pdf-render");
    assert_eq!(
        success_warnings[0].message,
        "Page 1 OCR render DPI was reduced from 150 to 1 to fit security_limits.max_content_size"
    );
}

/// GH: `extraction_timeout_secs` firing calls `config.cancel_token.cancel()`, but the
/// PDF OCR page fan-out in `pipeline.rs` never checked it, so already-spawned per-page
/// OCR work kept running after the caller had already received a `Timeout` error --
/// burning CPU and holding the shared Tesseract concurrency permits, degrading
/// unrelated concurrent extractions. This test proves a *pre-cancelled* token makes the
/// fan-out skip every page's backend call rather than merely being present alongside
/// them: `calls` asserts the exact count 0, not just "less than 3".
#[cfg(feature = "ocr")]
#[tokio::test]
#[serial_test::serial]
async fn extract_with_ocr_skips_backend_calls_when_cancel_token_is_already_cancelled() {
    use crate::cancellation::CancellationToken;
    use crate::core::config::OcrConfig;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let backend = Arc::new(CountingOcrBackend { calls: calls.clone() });
    crate::plugins::register_ocr_backend(backend).unwrap();

    let token = CancellationToken::new();
    token.cancel();

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "cancel-counting-backend".to_string(),
            ..Default::default()
        }),
        cancel_token: Some(token),
        ..Default::default()
    };

    let images = [
        image::DynamicImage::new_rgb8(4, 4),
        image::DynamicImage::new_rgb8(4, 4),
        image::DynamicImage::new_rgb8(4, 4),
    ];

    let result = extract_with_ocr(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    crate::plugins::unregister_ocr_backend("cancel-counting-backend").unwrap();

    assert!(
        matches!(result, Err(crate::XbergError::Cancelled)),
        "a cancelled fan-out must report the cancellation itself, not a wholesale OCR \
             backend failure: {result:?}"
    );
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "process_image must never run once cancel_token.is_cancelled() is already true"
    );
}

/// Companion negative control for the test above: same three-page batch, same backend,
/// but no cancellation requested. Proves the new cancellation checks are a true no-op
/// on the normal path -- every page still reaches the backend exactly once, not "at
/// least one" or "some".
#[cfg(feature = "ocr")]
#[tokio::test]
#[serial_test::serial]
async fn extract_with_ocr_calls_backend_for_every_page_when_not_cancelled() {
    use crate::core::config::OcrConfig;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let calls = Arc::new(AtomicUsize::new(0));
    let backend = Arc::new(CountingOcrBackend { calls: calls.clone() });
    crate::plugins::register_ocr_backend(backend).unwrap();

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "cancel-counting-backend".to_string(),
            ..Default::default()
        }),
        cancel_token: None,
        ..Default::default()
    };

    let images = [
        image::DynamicImage::new_rgb8(4, 4),
        image::DynamicImage::new_rgb8(4, 4),
        image::DynamicImage::new_rgb8(4, 4),
    ];

    let result = extract_with_ocr(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    crate::plugins::unregister_ocr_backend("cancel-counting-backend").unwrap();

    assert!(result.is_ok(), "unexpected error: {result:?}");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "every one of the 3 pages must reach process_image when cancel_token is None"
    );
}

/// Regression lock for the ground truth this fix relies on: a `Table`-classified paragraph
/// with no corresponding successfully recognized table already survives
/// `assemble_internal_document` untouched today (verified directly against
/// `crate::pdf::structure::assemble_internal_document` while investigating #1622). This is
/// why `append_unrecognized_table_fallback_paragraphs` below only needs to guard the
/// divergent case where the OCR element list and the hOCR-derived paragraph disagree,
/// rather than always injecting a fallback paragraph. ~keep
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn table_classified_paragraph_with_no_recognized_table_survives_assembly() {
    use crate::pdf::structure::assemble_internal_document;
    use crate::pdf::structure::types::{LayoutHintClass, PdfParagraph};

    let paragraph = PdfParagraph {
        text: "42 43 44 orphaned table text".to_string(),
        lines: Vec::new(),
        dominant_font_size: 12.0,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: false,
        layout_class: Some(LayoutHintClass::Table),
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: Some((0.0, 700.0, 200.0, 720.0)),
        word_count: 5,
    };

    let doc = assemble_internal_document(vec![vec![paragraph]], &[], None, &[], &Default::default());

    assert_eq!(doc.elements.len(), 1);
    assert_eq!(doc.elements[0].text, "42 43 44 orphaned table text");
}

#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn append_unrecognized_table_fallback_paragraphs_adds_missing_fallback_text() {
    use crate::pdf::structure::types::PdfParagraph;

    fn paragraph(text: &str) -> PdfParagraph {
        PdfParagraph {
            text: text.to_string(),
            lines: Vec::new(),
            dominant_font_size: 12.0,
            heading_level: None,
            is_bold: false,
            is_list_item: false,
            is_code_block: false,
            is_formula: false,
            is_page_furniture: false,
            layout_class: None,
            layout_region_path: None,
            ocr_source_spans: Vec::new(),
            caption_for: None,
            block_bbox: None,
            word_count: text.split_whitespace().count(),
        }
    }

    let mut paragraphs = vec![paragraph("an unrelated body paragraph")];
    append_unrecognized_table_fallback_paragraphs(&mut paragraphs, &["recovered orphaned table text".to_string()]);

    assert_eq!(
        paragraphs.len(),
        2,
        "the fallback text must be appended as its own paragraph"
    );
    assert_eq!(paragraphs[1].text, "recovered orphaned table text");
    assert_eq!(
        paragraphs[1].layout_class, None,
        "a fallback paragraph must render as ordinary text, not be re-tagged as a Table region"
    );
}

#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn append_unrecognized_table_fallback_paragraphs_skips_text_already_present() {
    use crate::pdf::structure::types::PdfParagraph;

    let existing = PdfParagraph {
        text: "duplicate content already carried by an existing paragraph".to_string(),
        lines: Vec::new(),
        dominant_font_size: 12.0,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: false,
        layout_class: None,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: None,
        word_count: 7,
    };

    let mut paragraphs = vec![existing];
    append_unrecognized_table_fallback_paragraphs(
        &mut paragraphs,
        &["duplicate content already carried by an existing paragraph".to_string()],
    );

    assert_eq!(
        paragraphs.len(),
        1,
        "text already present verbatim must not be duplicated as a second paragraph"
    );
}

/// GH#1645 -- distinct pages must expose distinct coordinate frames, each pinned to its
/// own render raster's exact dimensions, with the fixed `unit`/`origin` literals present
/// on the serialized JSON. Breaks if the capture reads a document-wide default instead
/// of this call's own `image_width_px`/`image_height_px`, or if `unit`/`origin` are
/// dropped from the record.
#[cfg(feature = "pdf")]
#[test]
fn two_pages_expose_distinct_coordinate_frames() {
    let public_config = ocr_config_including_elements();

    let mut page1_result = backend_result_with_one_element(1);
    let (page1_doc, _) = build_mixed_ocr_page_document(
        &mut page1_result,
        &public_config,
        1,
        1700,
        2200,
        612.0,
        792.0,
        disabled_page_margins(),
    )
    .expect("page 1 backend result must produce a page document");

    let mut page2_result = backend_result_with_one_element(2);
    let (page2_doc, _) = build_mixed_ocr_page_document(
        &mut page2_result,
        &public_config,
        2,
        1240,
        1754,
        612.0,
        792.0,
        disabled_page_margins(),
    )
    .expect("page 2 backend result must produce a page document");

    let frame1 = page1_doc
        .ocr_coordinate_frame
        .expect("page 1 must have a coordinate frame");
    let frame2 = page2_doc
        .ocr_coordinate_frame
        .expect("page 2 must have a coordinate frame");

    assert_eq!((frame1.page_number, frame1.width, frame1.height), (1, 1700, 2200));
    assert_eq!((frame2.page_number, frame2.width, frame2.height), (2, 1240, 1754));

    let json1 = serde_json::to_value(frame1).expect("frame must serialize");
    assert_eq!(json1["unit"], "pixel");
    assert_eq!(json1["origin"], "top_left");
}

/// GH#1645 -- `accepted_mixed_ocr_coordinate_frames` must sort its output by page
/// number rather than trusting `AHashMap` iteration order, which is unspecified.
/// Inserting pages out of order (3, then 1, then 2) pins that: removing the explicit
/// sort would make this test flaky rather than reliably failing, which is itself
/// evidence the sort is load-bearing.
#[cfg(feature = "pdf")]
#[test]
fn coordinate_frames_are_ordered_by_page_number() {
    fn page_with_frame(page_number: u32, width: u32, height: u32) -> crate::types::internal::InternalDocument {
        let mut doc = crate::types::internal::InternalDocument::new("pdf");
        doc.prebuilt_ocr_elements = Some(vec![crate::types::OcrElement {
            text: "word".to_string(),
            page_number,
            ..Default::default()
        }]);
        doc.ocr_coordinate_frame = Some(crate::types::internal::OcrPageCoordinateFrame::new(
            page_number,
            width,
            height,
        ));
        doc
    }

    let mut structured_pages = ahash::AHashMap::new();
    structured_pages.insert(3u32, page_with_frame(3, 300, 300));
    structured_pages.insert(1u32, page_with_frame(1, 100, 100));
    structured_pages.insert(2u32, page_with_frame(2, 200, 200));

    let frames = crate::extractors::pdf::accepted_mixed_ocr_coordinate_frames(&structured_pages);

    let page_numbers: Vec<u32> = frames.iter().map(|frame| frame.page_number).collect();
    assert_eq!(
        page_numbers,
        vec![1, 2, 3],
        "frames must be sorted by page number regardless of insertion/iteration order"
    );
}

/// GH#1645 -- three ways a frame must NOT appear, none of which is "invalid input
/// crashes":
/// (a) a page with public elements but no captured frame is omitted, not defaulted to
///     a zeroed record;
/// (b) `build_mixed_ocr_page_document` itself must not fabricate a frame when both the
///     page-local processed metadata and the render raster are degenerate (0x0);
/// (c) a page with a valid frame but no public elements is omitted -- nothing for a
///     consumer to join it to.
#[cfg(feature = "pdf")]
#[test]
fn a_page_without_valid_dimensions_does_not_get_a_frame() {
    {
        let mut page = crate::types::internal::InternalDocument::new("pdf");
        page.prebuilt_ocr_elements = Some(vec![crate::types::OcrElement {
            text: "word".to_string(),
            page_number: 1,
            ..Default::default()
        }]);
        assert!(page.ocr_coordinate_frame.is_none(), "test setup: no frame captured");

        let mut structured_pages = ahash::AHashMap::new();
        structured_pages.insert(1u32, page);

        let frames = crate::extractors::pdf::accepted_mixed_ocr_coordinate_frames(&structured_pages);
        assert!(
            frames.is_empty(),
            "a page with no captured frame must not appear in the output"
        );
    }

    {
        let mut result = backend_result_with_one_element(1);
        let public_config = ocr_config_including_elements();

        let page_doc = build_mixed_ocr_page_document(
            &mut result,
            &public_config,
            1,
            0,
            0,
            1000.0,
            1000.0,
            disabled_page_margins(),
        );

        if let Some((page_doc, _)) = page_doc {
            assert!(
                page_doc.ocr_coordinate_frame.is_none(),
                "a degenerate 0x0 raster with no valid processed metadata must not fabricate a frame"
            );
        }
    }

    {
        let mut page = crate::types::internal::InternalDocument::new("pdf");
        page.ocr_coordinate_frame = Some(crate::types::internal::OcrPageCoordinateFrame::new(1, 1700, 2200));
        assert!(
            page.prebuilt_ocr_elements.is_none(),
            "test setup: no public elements on this page"
        );

        let mut structured_pages = ahash::AHashMap::new();
        structured_pages.insert(1u32, page);

        let frames = crate::extractors::pdf::accepted_mixed_ocr_coordinate_frames(&structured_pages);
        assert!(
            frames.is_empty(),
            "a valid frame with no public elements must not appear in the output"
        );
    }
}

/// GH#1645 -- the frame must come from the page-local *processed* raster
/// (`OCR_PROCESSED_IMAGE_WIDTH/HEIGHT_METADATA_KEY`), not the rendered raster passed as
/// `image_width_px`/`image_height_px`, proving capture happens before that page-local
/// metadata is discarded. Deliberately mismatched (1000x1400 processed vs 800x1000
/// rendered) so reading the wrong source is distinguishable from reading the right one.
#[cfg(feature = "pdf")]
#[test]
fn the_frame_comes_from_the_page_local_processed_raster_not_the_render_raster() {
    let mut result = backend_result_with_one_element(1);
    result.metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
        serde_json::json!(1000),
    );
    result.metadata.additional.insert(
        crate::ocr_metadata_keys::OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
        serde_json::json!(1400),
    );
    let public_config = ocr_config_including_elements();

    let (page_doc, _) = build_mixed_ocr_page_document(
        &mut result,
        &public_config,
        1,
        800,
        1000,
        1000.0,
        1000.0,
        disabled_page_margins(),
    )
    .expect("a backend result with elements must produce a page document");

    let frame = page_doc
        .ocr_coordinate_frame
        .expect("valid processed metadata must produce a frame");
    assert_eq!(
        (frame.width, frame.height),
        (1000, 1400),
        "the frame must come from the page-local processed metadata (1000x1400), not the render raster (800x1000)"
    );
}

/// GH#1645 -- guards the `pipeline.rs` trap where the document-global restructuring
/// heuristic rebuilds a page's document and only hand-copied two fields
/// (`prebuilt_ocr_elements`, `processing_warnings`) forward, silently dropping the
/// coordinate frame on every non-`Plain` mixed-route output. `carry_page_ocr_payload_forward`
/// is the single choke point both call sites now use.
#[cfg(feature = "pdf")]
#[test]
fn carry_page_ocr_payload_forward_keeps_the_frame() {
    let mut existing = crate::types::internal::InternalDocument::new("pdf");
    existing.ocr_coordinate_frame = Some(crate::types::internal::OcrPageCoordinateFrame::new(4, 1700, 2200));
    existing.prebuilt_ocr_elements = Some(vec![crate::types::OcrElement {
        text: "word".to_string(),
        page_number: 4,
        ..Default::default()
    }]);
    existing.processing_warnings = vec![ocr_margin_filter_capability_warning()];

    let mut new_page_doc = crate::types::internal::InternalDocument::new("pdf");
    assert!(
        new_page_doc.ocr_coordinate_frame.is_none(),
        "test setup: the heuristic's freshly rebuilt document starts with no frame"
    );

    carry_page_ocr_payload_forward(&existing, &mut new_page_doc);

    assert_eq!(
        new_page_doc.ocr_coordinate_frame, existing.ocr_coordinate_frame,
        "the frame must survive being carried forward onto the heuristic's rebuilt document"
    );
    assert_eq!(
        new_page_doc.prebuilt_ocr_elements.as_ref().map(Vec::len),
        Some(1),
        "OCR elements must also still be carried forward"
    );
    assert_eq!(
        new_page_doc.processing_warnings.len(),
        1,
        "processing warnings must also still be carried forward"
    );
}

/// GH#2064: a route-level failure gives one record for each page it was asked to read, and
/// `recovered` follows the native text of that page.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn route_level_failure_reports_recovered_from_the_native_text_of_each_page() {
    use crate::types::{OcrPageFailure, PageBoundary};

    let native_text = "kept text\n \n";
    let boundaries = [
        PageBoundary {
            byte_start: 0,
            byte_end: 9,
            page_number: 1,
        },
        PageBoundary {
            byte_start: 10,
            byte_end: 11,
            page_number: 2,
        },
    ];
    let error = crate::XbergError::Ocr {
        message: "backend is absent".to_string(),
        source: None,
    };

    let failures = route_level_ocr_page_failures(&[1, 2, 3, 2], &error, native_text, &boundaries);

    let record = |page: u32, recovered: bool| OcrPageFailure {
        page,
        error: "OCR error: backend is absent".to_string(),
        recovered,
    };
    assert_eq!(
        failures,
        vec![record(1, true), record(2, false), record(3, false)],
        "page 1 has text, page 2 is whitespace, page 3 has no boundary, the repeat of page 2 adds nothing"
    );
}

/// Repeated failures on one page make one record: the first error stays, and the page is
/// recovered when any of its failures was.
#[cfg(all(feature = "pdf", any(feature = "ocr", feature = "ocr-pipeline")))]
#[test]
fn repeated_failures_on_one_page_merge_into_one_record() {
    use crate::types::OcrPageFailure;

    let record = |page: u32, error: &str, recovered: bool| OcrPageFailure {
        page,
        error: error.to_string(),
        recovered,
    };
    let mut failures = vec![record(2, "first error", false)];

    merge_ocr_page_failures(
        &mut failures,
        vec![
            record(2, "second error", true),
            record(4, "other page", false),
            record(2, "third error", false),
        ],
    );

    assert_eq!(
        failures,
        vec![record(2, "first error", true), record(4, "other page", false)],
        "page 2 keeps one record with its first error and is recovered; page 4 is added"
    );
}

#[cfg(all(feature = "pdf", feature = "formula-recognition"))]
#[test]
fn formula_layout_inputs_keep_only_replaced_pages_with_formula_regions() {
    use crate::core::config::LayoutDetectionConfig;
    use crate::core::config::layout::FormulaModel;
    use crate::layout::{BBox, DetectionResult, LayoutClass, LayoutDetection};

    let page = |class: LayoutClass| {
        let detection = LayoutDetection {
            class_name: class,
            confidence: 0.9,
            bbox: BBox {
                x1: 0.0,
                y1: 0.0,
                x2: 2.0,
                y2: 2.0,
            },
        };
        (
            image::DynamicImage::new_rgb8(4, 4),
            DetectionResult {
                page_width: 4,
                page_height: 4,
                detections: vec![detection],
            },
        )
    };
    let (images, detections): (Vec<_>, Vec<_>) = [LayoutClass::Formula, LayoutClass::Text, LayoutClass::Formula]
        .map(page)
        .into_iter()
        .unzip();
    let inputs = Some((images, detections));
    let replaced = |pages: &[u32]| -> ahash::AHashMap<u32, String> {
        pages.iter().map(|&page| (page, "ocr".to_string())).collect()
    };
    let with_model = |model: Option<FormulaModel>, vlm: bool| ExtractionConfig {
        layout: Some(LayoutDetectionConfig {
            formula_model: model,
            ..Default::default()
        }),
        ocr: Some(crate::core::config::OcrConfig {
            vlm_config: vlm.then(crate::core::config::LlmConfig::default),
            ..Default::default()
        }),
        ..Default::default()
    };
    let latex = with_model(Some(FormulaModel::LatexOcr), false);

    let (images, detections) = formula_layout_inputs_for_replaced_pages(inputs.clone(), &replaced(&[1, 2]), &latex)
        .expect("replaced page 1 holds a formula region");
    assert_eq!(images.iter().map(|image| image.width()).collect::<Vec<_>>(), [4, 0, 0]);
    assert_eq!(
        detections
            .iter()
            .map(|detection| detection.detections.len())
            .collect::<Vec<_>>(),
        [1, 0, 0]
    );
    assert!(formula_layout_inputs_for_replaced_pages(inputs.clone(), &replaced(&[2]), &latex).is_none());

    // `vlm` keeps the pages only when there is a VLM to ask, whether or not OCR is disabled;
    // without one it is as if unset.
    let vlm = with_model(Some(FormulaModel::Vlm), true);
    let vlm_ocr_disabled = ExtractionConfig {
        ocr_mode: crate::OcrMode::Disabled,
        ..vlm.clone()
    };
    for config in [vlm, vlm_ocr_disabled] {
        assert!(formula_layout_inputs_for_replaced_pages(inputs.clone(), &replaced(&[1]), &config).is_some());
    }
    for config in [
        with_model(Some(FormulaModel::Vlm), false),
        with_model(None, true),
        ExtractionConfig::default(),
    ] {
        assert!(formula_layout_inputs_for_replaced_pages(inputs.clone(), &replaced(&[1]), &config).is_none());
    }
}
