use super::*;

#[test]
fn test_trocr_backend_creation() {
    let backend = TrocrBackend::default_variant();
    assert_eq!(backend.name(), "candle-trocr");
    assert_eq!(backend.backend_type(), OcrBackendType::Candle);
}

#[test]
fn test_trocr_language_support() {
    let backend = TrocrBackend::default_variant();
    assert!(backend.supports_language("eng"));
    assert!(backend.supports_language("en"));
    assert!(!backend.supports_language("deu"));
    assert!(!backend.supports_language("fra"));
}

#[test]
fn test_trocr_supported_languages() {
    let backend = TrocrBackend::default_variant();
    let langs = backend.supported_languages();
    assert!(langs.contains(&"eng".to_string()));
    assert!(langs.contains(&"en".to_string()));
}

#[test]
fn test_trocr_german_variant_language_support() {
    let config = OcrConfig {
        backend_options: Some(serde_json::json!({"variant": "large-handwritten-german"})),
        ..Default::default()
    };
    let backend = TrocrBackend::default_variant();
    assert!(backend.supports_language_for(&config, "deu"));
    assert!(backend.supports_language_for(&config, "de"));
    assert!(!backend.supports_language_for(&config, "eng"));
    assert_eq!(backend.supported_languages_for(&config), vec!["deu", "de"]);

    let german_backend = TrocrBackend::new(TrocrVariant::LargeHandwrittenGerman);
    assert!(german_backend.supports_language("deu"));
    assert!(!german_backend.supports_language("eng"));
}

#[test]
fn test_parse_options_defaults() {
    let config = OcrConfig::default();
    let options = TrocrBackend::parse_options(&config).unwrap();
    assert_eq!(options.variant, None);
    assert_eq!(options.device, DevicePreference::Auto);
    assert!(!options.full_page);
}

#[test]
fn test_parse_options_full_page_and_german_variant() {
    let config = OcrConfig {
        backend_options: Some(serde_json::json!({
            "variant": "large-handwritten-german",
            "full_page": true
        })),
        ..Default::default()
    };
    let options = TrocrBackend::parse_options(&config).unwrap();
    assert_eq!(options.variant, Some(TrocrVariant::LargeHandwrittenGerman));
    assert!(options.full_page);
}

#[test]
fn test_parse_options_custom_variant() {
    let config = OcrConfig {
        backend_options: Some(serde_json::json!({
            "variant": "large-printed"
        })),
        ..Default::default()
    };
    let options = TrocrBackend::parse_options(&config).unwrap();
    assert_eq!(options.variant, Some(TrocrVariant::LargePrinted));
}

#[test]
fn test_parse_options_custom_device() {
    let config = OcrConfig {
        backend_options: Some(serde_json::json!({
            "device": "cpu"
        })),
        ..Default::default()
    };
    let options = TrocrBackend::parse_options(&config).unwrap();
    assert_eq!(options.device, DevicePreference::Cpu);
}

#[test]
fn test_parse_options_hf_cache_and_revision() {
    let config = OcrConfig {
        backend_options: Some(serde_json::json!({
            "cache_dir": "/tmp/trocr-cache",
            "hf_revision": "trocr-revision"
        })),
        ..Default::default()
    };
    let options = TrocrBackend::parse_options(&config).unwrap();
    assert_eq!(options.cache_dir.as_deref(), Some(Path::new("/tmp/trocr-cache")));
    assert_eq!(options.hf_revision.as_deref(), Some("trocr-revision"));
}

#[test]
fn test_initialize_and_shutdown() {
    let backend = TrocrBackend::default_variant();
    assert!(backend.initialize().is_ok());
    assert!(backend.shutdown().is_ok());
}

#[test]
fn test_engine_pool_key_mapping() {
    let base_printed = variant_discriminant(TrocrVariant::BasePrinted);
    let large_printed = variant_discriminant(TrocrVariant::LargePrinted);
    let base_handwritten = variant_discriminant(TrocrVariant::BaseHandwritten);
    let large_handwritten = variant_discriminant(TrocrVariant::LargeHandwritten);
    let german_handwritten = variant_discriminant(TrocrVariant::LargeHandwrittenGerman);

    assert_eq!(base_printed, 0);
    assert_eq!(large_printed, 1);
    assert_eq!(base_handwritten, 2);
    assert_eq!(large_handwritten, 3);
    assert_eq!(german_handwritten, 4);

    let discriminants = [
        base_printed,
        large_printed,
        base_handwritten,
        large_handwritten,
        german_handwritten,
    ];
    for (i, &d1) in discriminants.iter().enumerate() {
        for (j, &d2) in discriminants.iter().enumerate() {
            if i != j {
                assert_ne!(d1, d2, "Discriminants for variants {} and {} must be unique", i, j);
            }
        }
    }
}

#[tokio::test]
async fn configured_resize_budget_rejects_png_before_model_initialization() {
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::new_rgb8(64, 16)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    let backend = TrocrBackend {
        stop_before_model: true,
        ..TrocrBackend::default_variant()
    };
    let mut config = OcrConfig {
        security_limits: Some(SecurityLimits {
            max_content_size: 1 << 20,
            ..Default::default()
        }),
        ..Default::default()
    };
    let error = backend.process_image(png.get_ref(), &config).await.unwrap_err();
    assert!(
        matches!(&error, crate::XbergError::Validation { message, .. }
            if message.contains("64x16") && message.contains("security_limits.max_content_size")),
        "a small valid line must fail the configured resize budget: {error}"
    );

    config.security_limits.as_mut().unwrap().max_content_size = 16 << 20;
    let error = backend.process_image(png.get_ref(), &config).await.unwrap_err();
    assert!(
        matches!(&error, crate::XbergError::Ocr { message, source: None }
            if message == "TrOCR reached model initialization"),
        "{error}"
    );
}

#[tokio::test]
async fn configured_raster_budget_is_checked_before_truncated_pixels() {
    let bmp = crate::extraction::image_decode::bmp_with_declared_dimensions(32, 32);
    let backend = TrocrBackend::new(TrocrVariant::BasePrinted);
    let limit = 1024;
    assert!(bmp.len() < limit);
    let config = OcrConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_content_size: limit,
            ..Default::default()
        }),
        ..Default::default()
    };
    let error = backend
        .process_image(&bmp, &config)
        .await
        .expect_err("decoded raster exceeds the budget");
    assert!(
        matches!(&error, crate::XbergError::Validation { message, .. }
        if message.contains("security_limits.max_content_size")),
        "{error}"
    );

    let error = backend
        .process_image(&bmp, &OcrConfig::default())
        .await
        .expect_err("the admitted raster has truncated pixels");
    assert!(
        matches!(&error, crate::XbergError::Ocr { message, source: Some(_) }
        if message.starts_with("TrOCR image decode failed:")),
        "{error}"
    );
}

#[tokio::test]
async fn configured_encoded_budget_rejects_a_file_before_decoding() {
    let temp = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(temp.path(), [0; 64]).unwrap();
    let config = OcrConfig {
        security_limits: Some(crate::extractors::security::SecurityLimits {
            max_content_size: 32,
            ..Default::default()
        }),
        ..Default::default()
    };
    let error = TrocrBackend::new(TrocrVariant::BasePrinted)
        .process_image_file(temp.path(), &config)
        .await
        .expect_err("encoded file exceeds the budget");
    assert!(
        matches!(&error, crate::XbergError::Validation { message, .. }
        if message.contains("encoded image file exceeds security_limits.max_content_size")),
        "{error}"
    );
}

fn fixture_bytes(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../test_documents/images/{name}"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read fixture {}: {e}", path.display()))
}

/// A whole scanned page (595x842, an A4-shaped raster) must be rejected before TrOCR
/// wastes a forward pass hallucinating line-shaped text on it.
///
/// This regression-guards the fix for the bug measured against
/// `test_documents/pdf_scanned/ordinance_2197_scanned.pdf`: `candle-trocr` exited 0 and
/// emitted 145 bytes of receipt-shaped hallucination (`AMOUNT NAME`, `CASHIER`, ...) for a
/// 16-page zoning ordinance, because nothing rejected the full-page raster before it was
/// force-resized to 384x384 and decoded anyway. Before the fix (no `reject_whole_page_input`
/// call in `process_image`), this assertion fails: `is_err()` is `false` because no check
/// exists to reject a full-page input.
#[test]
fn test_reject_whole_page_input_rejects_full_page_raster() {
    let bytes = fixture_bytes("ocr_test_original.png");
    let dimensions = xberg_candle_ocr::models::image_processor::dimensions(&bytes).unwrap();
    let result = reject_whole_page_input(dimensions);
    assert!(
        result.is_err(),
        "a 595x842 full-page raster must be rejected as line-level TrOCR input, got Ok"
    );
    let message = result.unwrap_err().to_string();
    assert!(
        message.contains("full page"),
        "error message must explain the mismatch, got: {message}"
    );
}

/// A genuine single-line crop (800x200, wide and short) must be accepted.
#[test]
fn test_reject_whole_page_input_accepts_line_crop() {
    let bytes = fixture_bytes("test_hello_world.png");
    let dimensions = xberg_candle_ocr::models::image_processor::dimensions(&bytes).unwrap();
    let result = reject_whole_page_input(dimensions);
    assert!(
        result.is_ok(),
        "an 800x200 single-line crop must be accepted, got {:?}",
        result.err().map(|e| e.to_string())
    );
}

fn synthetic_page_png(width: u32, height: u32, lines: &[(u32, u32, u32, u32)]) -> Vec<u8> {
    let mut image = image::RgbImage::from_pixel(width, height, image::Rgb([255, 255, 255]));
    for &(left, top, line_width, line_height) in lines {
        for y in top..top + line_height {
            for x in left..left + line_width {
                image.put_pixel(x, y, image::Rgb([0, 0, 0]));
            }
        }
    }
    let mut png = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(image)
        .write_to(&mut png, image::ImageFormat::Png)
        .unwrap();
    png.into_inner()
}

#[test]
fn full_page_recognizes_each_segmented_line_in_reading_order_without_model() {
    let gold = [(10, 20, 120, 18), (30, 60, 80, 22), (5, 120, 150, 25)];
    let bytes = synthetic_page_png(200, 180, &gold);
    let image = image::load_from_memory(&bytes).unwrap();
    let mut crop_dims = Vec::new();
    let mut call = 0usize;

    let segmented = recognize_segmented_page(&image, |crop| {
        crop_dims.push((crop.width(), crop.height()));
        let text = format!("  line {}  ", call + 1);
        call += 1;
        Ok(text)
    })
    .unwrap();

    assert_eq!(segmented.detected_lines, 3, "all three lines must be detected");
    assert_eq!(
        crop_dims,
        vec![(120, 18), (80, 22), (150, 25)],
        "each line crop must reach the recognizer in top-to-bottom order with exact geometry"
    );
    assert_eq!(
        segmented
            .lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>(),
        vec!["line 1", "line 2", "line 3"]
    );
    let regions = segmented
        .lines
        .iter()
        .map(|line| (line.region.left, line.region.top, line.region.width, line.region.height))
        .collect::<Vec<_>>();
    assert_eq!(regions, gold.to_vec());
    assert_eq!(call, 3, "every detected line must be passed to the recognizer");
}

#[test]
fn one_cut_off_line_marks_the_whole_page_truncated() {
    let lines = [(10, 20, 120, 18), (30, 60, 80, 22), (20, 100, 150, 25)];
    let image = image::load_from_memory(&synthetic_page_png(200, 160, &lines)).unwrap();
    let mut answers = [("one", false), ("two", true), ("three", false)].into_iter();
    let mut truncated = false;

    let page = recognize_segmented_page(&image, |_| {
        let (content, cut_off) = answers.next().expect("one answer per line");
        let output = CandleOcrOutput {
            content: content.to_string(),
            is_structured_markdown: false,
            confidence: None,
            output_repaired: false,
            truncated: cut_off,
        };
        Ok(take_line(output, &mut truncated))
    })
    .unwrap();

    assert_eq!(
        page.lines.iter().map(|line| line.text.as_str()).collect::<Vec<_>>(),
        vec!["one", "two", "three"]
    );
    assert!(truncated);
}

#[test]
fn full_page_blank_page_is_handled_without_calling_recognizer() {
    let bytes = synthetic_page_png(120, 400, &[]);
    let image = image::load_from_memory(&bytes).unwrap();
    let mut calls = 0usize;
    let segmented = recognize_segmented_page(&image, |_| {
        calls += 1;
        Ok("unexpected".to_string())
    })
    .unwrap();
    assert_eq!(segmented.detected_lines, 0);
    assert!(segmented.lines.is_empty());
    assert_eq!(calls, 0, "a no-line page must not invoke TrOCR");

    let document = build_full_page_document(segmented, &bytes, &OcrConfig::default()).unwrap();
    assert!(document.content.is_empty());
    assert!(document.ocr_elements.is_none());
    assert_eq!(document.processing_warnings.len(), 1);
    assert_eq!(document.processing_warnings[0].source, "candle-trocr");
    assert!(
        document.processing_warnings[0].message.contains("no text lines"),
        "blank page warning must name the cause: {}",
        document.processing_warnings[0].message
    );
}

#[test]
fn full_page_document_combines_lines_and_geometry() {
    let gold = [(10, 20, 120, 18), (30, 60, 80, 22)];
    let bytes = synthetic_page_png(200, 120, &gold);
    let segmented = SegmentedPage {
        detected_lines: 2,
        skipped_regions: 0,
        lines: vec![
            RecognizedLine {
                region: LineRegion {
                    left: 10,
                    top: 20,
                    width: 120,
                    height: 18,
                },
                text: "first line".to_string(),
            },
            RecognizedLine {
                region: LineRegion {
                    left: 30,
                    top: 60,
                    width: 80,
                    height: 22,
                },
                text: "second line".to_string(),
            },
        ],
    };

    let document = build_full_page_document(segmented, &bytes, &OcrConfig::default()).unwrap();
    assert_eq!(document.content, "first line\nsecond line");
    assert_eq!(document.mime_type, "text/plain");
    assert!(document.metadata.ocr_used);
    let elements = document.ocr_elements.as_ref().expect("line geometry must be emitted");
    assert_eq!(elements.len(), 2);
    assert_eq!(elements[0].text, "first line");
    assert_eq!(
        elements[0].geometry,
        OcrBoundingGeometry::Rectangle {
            left: 10,
            top: 20,
            width: 120,
            height: 18,
        }
    );
    assert_eq!(elements[0].level, OcrElementLevel::Line);
    assert_eq!(elements[0].confidence.recognition, 0.0);
    assert_eq!(
        elements[0].backend_metadata.get("recognition_confidence_unavailable"),
        Some(&serde_json::json!(true))
    );
    assert_eq!(
        elements[1].geometry,
        OcrBoundingGeometry::Rectangle {
            left: 30,
            top: 60,
            width: 80,
            height: 22,
        }
    );
    assert!(document.processing_warnings.is_empty());
}

#[tokio::test]
async fn full_page_option_admits_tall_page_while_default_rejects_it() {
    let bytes = synthetic_page_png(64, 400, &[(10, 20, 40, 10)]);
    let backend = TrocrBackend {
        stop_before_model: true,
        ..TrocrBackend::default_variant()
    };

    let error = backend.process_image(&bytes, &OcrConfig::default()).await.unwrap_err();
    assert!(
        matches!(&error, crate::XbergError::Validation { message, .. } if message.contains("full page")),
        "default line-only mode must still reject a tall page: {error}"
    );

    let config = OcrConfig {
        backend_options: Some(serde_json::json!({"full_page": true})),
        ..Default::default()
    };
    let error = backend.process_image(&bytes, &config).await.unwrap_err();
    assert!(
        matches!(&error, crate::XbergError::Ocr { message, source: None }
            if message == "TrOCR reached model initialization"),
        "full_page must admit a tall page through to model initialization: {error}"
    );
}

#[test]
fn the_probe_reports_a_model_that_will_be_downloaded() {
    let cache = tempfile::tempdir().unwrap();
    let config = OcrConfig {
        backend_options: Some(serde_json::json!({"cache_dir": cache.path()})),
        ..Default::default()
    };

    let check = TrocrBackend::default_variant().probe(&config);

    assert_eq!(
        (check.name.as_str(), check.status, check.message.as_str()),
        (
            "ocr.candle-trocr",
            crate::doctor::ProbeStatus::Skip,
            "models not cached locally (will download on first use)"
        )
    );
}

#[test]
fn a_region_too_tall_to_be_a_line_is_reported_and_not_recognized() {
    // The tall region is three blocks one blank row apart: bridged into one band, and no vertical
    // run long enough to be erased as a rule. ~keep
    let marks = [
        (10, 20, 120, 18),
        (10, 100, 120, 120),
        (10, 221, 120, 120),
        (10, 342, 120, 120),
    ];
    let bytes = synthetic_page_png(200, 800, &marks);
    let image = image::load_from_memory(&bytes).unwrap();
    let mut heights = Vec::new();

    let segmented = recognize_segmented_page(&image, |crop| {
        heights.push(crop.height());
        Ok("line".to_string())
    })
    .unwrap();

    assert_eq!(heights, vec![18]);
    assert_eq!(segmented.skipped_regions, 1);
    let document = build_full_page_document(segmented, &bytes, &OcrConfig::default()).unwrap();
    assert_eq!(document.processing_warnings.len(), 1);
    assert_eq!(
        document.processing_warnings[0].message,
        "full-page segmentation left 1 region(s) unread that are too tall to be one text line"
    );
}
