#![cfg(all(
    feature = "ocr",
    feature = "pdf",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

use std::sync::Mutex;

use xberg::{ExtractInput, ExtractedDocument, ExtractionConfig, ExtractionMethod, ExtractionResult};

const TALL_JPEG: &[u8] = include_bytes!("../../../fixtures/repros/tall-scan-strips/jpeg-tall.pdf");
const MIXED_JPEG: &[u8] = include_bytes!("../../../fixtures/repros/tall-scan-strips/jpeg-mixed.pdf");
const TALL: &[u8] = include_bytes!("../../../fixtures/repros/tall-scan-strips/strict-tall.pdf");
const BILEVEL: &[u8] = include_bytes!("../../../fixtures/repros/tall-scan-strips/bilevel-tall.pdf");
const TALL_PREDICTOR: &[u8] = include_bytes!("../../../fixtures/repros/tall-scan-strips/predictor-mixed.pdf");
const NEUTRAL_RGB: &[u8] = include_bytes!("../../../fixtures/repros/tall-scan-strips/neutral-rgb-tall.pdf");
const MIXED: &[u8] = include_bytes!("../../../fixtures/repros/tall-scan-strips/strict-mixed.pdf");
const SHORT: &[u8] = include_bytes!("../../../fixtures/repros/tall-scan-strips/strict-short.pdf");
const ORACLE: &str = include_str!("../../../fixtures/repros/tall-scan-strips/expected.txt");
const STRIP_WARNING: &str = "source-image strips.";

/// The process is sized to one Tesseract recognition session, so
/// overlapping test extractions would queue inside that limit and count the wait toward the
/// per-extraction timeout. Run one extraction at a time and do the waiting outside it.
fn acquire_ocr_slot() -> std::sync::MutexGuard<'static, ()> {
    static OCR_SLOT: Mutex<()> = Mutex::new(());
    OCR_SLOT.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn size_process() {
    xberg::configure_runtime(&xberg::ConcurrencyConfig {
        max_threads: Some(1),
        max_concurrent_ocr: None,
    })
    .expect("size the process before the first extraction");
}

/// Every public extraction of this binary goes through here: one that built the pools unsized would
/// make [`size_process`] fail in the tests that run after it.
async fn extract_public(input: ExtractInput, config: &ExtractionConfig) -> xberg::Result<ExtractionResult> {
    size_process();
    xberg::extract(input, config).await
}

fn extraction_config() -> ExtractionConfig {
    size_process();
    serde_json::from_value(serde_json::json!({
        "use_cache": false,
        "output_format": "plain",
        "ocr": {"backend": "tesseract", "language": ["eng"]},
        "pages": {"extract_pages": true},
    }))
    .expect("one-thread Tesseract configuration")
}

fn extract(bytes: &[u8], config: &ExtractionConfig) -> ExtractedDocument {
    extract_mime(bytes, "application/pdf", config)
}

fn extract_mime(bytes: &[u8], mime: &str, config: &ExtractionConfig) -> ExtractedDocument {
    let _slot = acquire_ocr_slot();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("integration runtime");
    let mut result = runtime
        .block_on(extract_public(
            ExtractInput::from_bytes(bytes.to_vec(), mime, None),
            config,
        ))
        .expect("extract with the real Tesseract backend");
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    assert_eq!(result.results.len(), 1);
    result.results.pop().expect("one extracted document")
}

fn words(text: &str) -> Vec<&str> {
    text.split_whitespace()
        .map(|word| word.trim_matches(|character: char| !character.is_ascii_alphanumeric()))
        .filter(|word| !word.is_empty())
        .collect()
}

fn strip_warning(document: &ExtractedDocument) -> bool {
    document
        .processing_warnings
        .iter()
        .any(|warning| warning.message.contains(STRIP_WARNING))
}

fn assert_image_text(document: &ExtractedDocument, used_strips: bool) {
    let expected_words = words(ORACLE);
    assert_eq!(expected_words.len(), 440);
    assert_eq!(ORACLE.lines().count(), 40);
    assert_eq!(ORACLE.lines().collect::<std::collections::HashSet<_>>().len(), 40);
    assert_eq!(document.extraction_method, Some(ExtractionMethod::Ocr));
    assert!(document.metadata.ocr_used);
    assert_eq!(strip_warning(document), used_strips);
    assert_eq!(words(&document.content), expected_words);
    let pages = document.pages.as_ref().expect("one original PDF page");
    assert_eq!(pages.len(), 1);
    assert_eq!(pages[0].page_number, 1);
    assert_eq!(words(&pages[0].content), expected_words);
    if used_strips {
        let confidence = pages[0].ocr_confidence.as_ref().expect("one page confidence summary");
        assert_eq!(confidence.word_count, 440);
        assert_eq!(confidence.backend, "tesseract");
    }
}

fn standalone_gray_png(pdf: &[u8], height: u32) -> Vec<u8> {
    use image::ImageEncoder;
    let source = lopdf::Document::load_mem(pdf).unwrap();
    let mut images = source
        .objects
        .values()
        .filter_map(|object| object.as_stream().ok())
        .filter(|stream| stream.dict.get(b"Subtype").and_then(lopdf::Object::as_name).ok() == Some(b"Image"));
    let stream = images.next().unwrap();
    assert!(images.next().is_none());
    assert_eq!(
        stream.dict.get(b"ColorSpace").and_then(lopdf::Object::as_name).unwrap(),
        b"DeviceGray"
    );
    let width = stream.dict.get(b"Width").and_then(lopdf::Object::as_i64).unwrap() as u32;
    let source_height = stream.dict.get(b"Height").and_then(lopdf::Object::as_i64).unwrap() as u32;
    let mut pixels = stream.decompressed_content().unwrap();
    assert_eq!(pixels.len(), (width * source_height) as usize);
    assert!(height >= source_height);
    pixels.resize((width * height) as usize, 255);
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&pixels, width, height, image::ExtendedColorType::L8)
        .unwrap();
    png
}

#[test]
fn clamped_standalone_tall_png_recovers_every_source_word() {
    let config = extraction_config();
    let tall = extract_mime(&standalone_gray_png(TALL, 12000), "image/png", &config);
    assert!(tall.metadata.ocr_used);
    assert_image_text(&tall, true);
    assert!(tall.metadata.image_preprocessing.is_none());
    let short = extract_mime(&standalone_gray_png(SHORT, 3600), "image/png", &config);
    assert!(short.metadata.ocr_used);
    assert!(!strip_warning(&short));
    assert!(
        !short
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("source-image strips were not used"))
    );
}

#[test]
fn a_standalone_tall_png_without_certified_blank_rows_names_the_skip() {
    let config = extraction_config();
    let two_columns = two_column_gray_png(TALL, 12000);
    let document = extract_mime(&two_columns, "image/png", &config);
    assert!(document.metadata.ocr_used);
    assert!(!strip_warning(&document));
    let warnings = document
        .processing_warnings
        .iter()
        .filter(|warning| warning.message.contains("source-image strips were not used"))
        .map(|warning| warning.message.as_ref())
        .collect::<Vec<_>>();
    let [warning] = warnings.as_slice() else {
        panic!("expected one skip warning, got {warnings:?}");
    };
    assert!(warning.starts_with("Standalone image OCR reduced "), "{warning}");
    assert!(warning.ends_with("The text may be incomplete."), "{warning}");
    assert!(!warning.contains("requires PDF input"), "{warning}");
}

/// Two 900 px columns separated by a 100 px gap exceed the certified column gap, so the
/// source rows cannot be certified and recovery must say so rather than guess. ~keep
fn two_column_gray_png(pdf: &[u8], height: u32) -> Vec<u8> {
    use image::ImageEncoder;
    let source = standalone_gray_png(pdf, height);
    let decoded = image::load_from_memory(&source).unwrap().into_luma8();
    let (width, _) = decoded.dimensions();
    let column = 900;
    let output_width = 1900;
    let mut pixels = vec![255; (output_width * height) as usize];
    for row in 0..height {
        for x in 0..column {
            let sample = decoded.get_pixel(x, row)[0];
            pixels[(row * output_width + x) as usize] = sample;
            pixels[(row * output_width + column + 100 + x) as usize] = sample;
        }
    }
    assert_eq!(width, 1275);
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(&pixels, output_width, height, image::ExtendedColorType::L8)
        .unwrap();
    png
}

#[test]
fn tall_scan_recovers_every_source_line_once_in_order() {
    let document = extract(TALL, &extraction_config());
    assert_image_text(&document, true);
    assert_eq!(
        document.metadata.additional.get("ocr_page_segmentation_modes"),
        Some(&serde_json::json!([{ "page_number": 1, "psm": 11 }]))
    );
}

#[test]
fn bilevel_tall_scan_recovers_every_source_line_once_in_order() {
    assert_bilevel_text(&extract(BILEVEL, &extraction_config()));
}

fn assert_bilevel_text(document: &ExtractedDocument) {
    assert_eq!(document.extraction_method, Some(ExtractionMethod::Ocr));
    assert!(strip_warning(document));
    let pages = document.pages.as_ref().unwrap();
    let [page] = pages.as_slice() else {
        panic!("expected one page, got {}", pages.len());
    };
    assert_eq!(page.page_number, 1);
    assert_eq!(page.ocr_confidence.as_ref().unwrap().word_count, 440);
    let expected = words(ORACLE);
    for actual in [words(&document.content), words(&page.content)] {
        assert_eq!(actual.len(), expected.len());
        let (rows, remainder) = actual.as_chunks::<11>();
        assert!(remainder.is_empty());
        assert_eq!(rows.len(), 40);
        for (row, expected_row) in rows.iter().zip(expected.chunks(11)) {
            assert_eq!(&row[..10], &expected_row[..10]);
        }
        let exact_tags = rows
            .iter()
            .zip(expected.chunks(11))
            .filter(|(row, expected_row)| row[10] == expected_row[10])
            .count();
        assert!(exact_tags >= 36, "only {exact_tags} of 40 distinct row tags recognized");
    }
}

#[test]
fn in_cap_scan_keeps_original_ocr_route_and_text() {
    assert_image_text(&extract(SHORT, &extraction_config()), false);
}

#[test]
fn neutral_rgb_tall_scan_recovers_every_source_line_once_in_order() {
    assert_image_text(&extract(NEUTRAL_RGB, &extraction_config()), true);
}

#[test]
fn mixed_pdf_preserves_the_native_page_and_recovers_the_tall_scan() {
    let document = extract(MIXED, &extraction_config());
    let native = "The native page remains unchanged.\n".repeat(10);
    let pages = document.pages.as_ref().expect("two original PDF pages");
    assert_eq!(document.extraction_method, Some(ExtractionMethod::Mixed));
    assert!(document.metadata.ocr_used);
    assert!(strip_warning(&document));
    assert_eq!(pages.len(), 2);
    assert_eq!((pages[0].page_number, pages[1].page_number), (1, 2));
    assert_eq!(words(&pages[0].content), words(&native));
    assert_eq!(words(&pages[1].content), words(ORACLE));
    assert_eq!(words(&document.content), words(&format!("{native}{ORACLE}")));
    let confidence = pages[1].ocr_confidence.as_ref().expect("mixed OCR page confidence");
    assert_eq!(confidence.word_count, 440);
    assert_eq!(confidence.backend, "tesseract");
}

#[test]
fn disabling_ocr_leaves_the_tall_scan_unrecognized() {
    let result = extract(
        TALL,
        &ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..extraction_config()
        },
    );
    assert!(result.content.is_empty());
    assert!(!result.metadata.ocr_used);
    assert!(!strip_warning(&result));
}

#[test]
fn low_per_page_content_limit_keeps_existing_render_fallback() {
    let mut config = extraction_config();
    config
        .security_limits
        .get_or_insert_with(Default::default)
        .max_content_size = 32 * 1024 * 1024;
    let document = extract(TALL, &config);
    assert!(!strip_warning(&document));
    assert_eq!(document.pages.as_ref().expect("original page record").len(), 1);
}

#[test]
fn tall_gray_jpeg_recovers_every_source_word_after_render_budget_refusal() {
    assert_image_text(&extract(TALL_JPEG, &extraction_config()), true);
}

#[test]
fn tall_gray_jpeg_recovers_every_source_word_with_default_settings() {
    let expected_words = words(ORACLE);
    assert_eq!(expected_words.len(), 440);
    for value in [
        serde_json::json!({ "use_cache": false }),
        serde_json::json!({ "use_cache": false, "output_format": "plain" }),
    ] {
        let config: ExtractionConfig = serde_json::from_value(value).expect("default extraction configuration");
        let document = extract(TALL_JPEG, &config);
        assert_eq!(document.extraction_method, Some(ExtractionMethod::Ocr));
        assert!(document.metadata.ocr_used);
        assert!(strip_warning(&document), "{:?}", document.processing_warnings);
        assert_eq!(words(&document.content), expected_words);
    }
}

#[test]
fn tall_gray_jpeg_keeps_the_existing_refusal_for_forced_or_very_low_budget_ocr() {
    let forced = ExtractionConfig {
        ocr_mode: xberg::OcrMode::Force,
        ..extraction_config()
    };
    let mut low = extraction_config();
    low.security_limits
        .get_or_insert_with(Default::default)
        .max_content_size = 16 * 1024 * 1024;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    for config in [forced, low] {
        let _slot = acquire_ocr_slot();
        let input = ExtractInput::from_bytes(TALL_JPEG.to_vec(), "application/pdf", None);
        let error = runtime
            .block_on(extract_public(input, &config))
            .expect_err("existing render refusal");
        let xberg::XbergError::Parsing {
            source: Some(source), ..
        } = error
        else {
            panic!("expected typed Native render error, got {error:?}");
        };
        let native = source.downcast_ref::<xberg_native_pdf::Error>().or_else(|| {
            source
                .source()
                .and_then(|cause| cause.downcast_ref::<xberg_native_pdf::Error>())
        });
        assert!(matches!(native, Some(xberg_native_pdf::Error::Image(_))));
    }
}

/// A request that strips cannot serve preserves the render refusal and reports the noisy
/// embedded-image probe.
#[test]
fn tall_gray_jpeg_structure_request_keeps_the_typed_refusal_and_reports_retry_noise() {
    let config: ExtractionConfig = serde_json::from_value(serde_json::json!({
        "use_cache": false,
        "output_format": "djot",
        "include_document_structure": true,
        "ocr": {
            "backend": "tesseract",
            "language": ["eng"],
            // The segmented retry returns a fragmented read whose short-word ratio sits below
            // the default noise threshold, so judge this fixture against a tighter noise bound.
            "quality_thresholds": {
                "min_words_for_ocr_output_check": 10,
                "max_ocr_output_fragmented_word_ratio": 0.2,
            },
        },
    }))
    .expect("configuration that bypasses the strip recovery");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _slot = acquire_ocr_slot();
    let outcome = runtime.block_on(extract_public(
        ExtractInput::from_bytes(TALL_JPEG.to_vec(), "application/pdf", None),
        &config,
    ));
    let error = match outcome {
        Err(error) => error,
        Ok(result) => panic!(
            "the refused page must not be reported as read: {:?}",
            result
                .results
                .first()
                .map(|document| document.content.chars().take(120).collect::<String>())
        ),
    };
    let xberg::XbergError::Parsing {
        message,
        source: Some(source),
    } = error
    else {
        panic!("expected the typed render refusal, got {error:?}");
    };
    assert!(message.contains("image working budget"), "{message}");
    assert!(message.contains("the retry read was rejected as noise"), "{message}");
    let native = source.downcast_ref::<xberg_native_pdf::Error>().or_else(|| {
        source
            .source()
            .and_then(|cause| cause.downcast_ref::<xberg_native_pdf::Error>())
    });
    assert!(matches!(native, Some(xberg_native_pdf::Error::Image(_))));
}

/// The retry of a refused page on its embedded image runs on the mixed route, where a native page
/// precedes the scan. The dimension clamp leaves the read illegible, so the page stays unread and
/// its failure names the noise instead of reporting the read as the page text.
fn assert_noisy_retry_read_is_a_page_failure(config: &ExtractionConfig) {
    let document = extract(MIXED_JPEG, config);
    let native = "The native page remains unchanged.\n".repeat(10);
    assert_eq!(words(&document.content), words(&native));
    let pages = document.pages.as_ref().expect("two original PDF pages");
    assert_eq!(pages.len(), 2);
    assert!(pages[1].content.trim().is_empty(), "{:?}", pages[1].content);
    let failures = document
        .ocr_page_failures
        .as_ref()
        .expect("the refused page is recorded");
    let [failure] = failures.as_slice() else {
        panic!("expected one page failure, got {failures:?}");
    };
    assert_eq!(failure.page, 2);
    assert!(!failure.recovered);
    for part in ["image working budget", "the retry read was rejected as noise"] {
        assert!(failure.error.contains(part), "{part}: {}", failure.error);
    }
}

#[test]
fn tall_gray_jpeg_page_read_as_noise_is_reported_as_a_failure_not_adopted() {
    assert_noisy_retry_read_is_a_page_failure(&extraction_config());
}

/// An explicit pipeline takes its own retry on the refused page, with its own noise check.
#[test]
fn explicit_pipeline_reports_a_noisy_retry_read_as_a_page_failure_too() {
    let config: ExtractionConfig = serde_json::from_value(serde_json::json!({
        "use_cache": false,
        "ocr": {
            "backend": "tesseract",
            "language": ["eng"],
            "pipeline": {"stages": [{"backend": "tesseract", "backend_options": {"use_cache": false}}]},
        },
        "pages": {"extract_pages": true},
    }))
    .expect("explicit-pipeline Tesseract configuration");
    assert_noisy_retry_read_is_a_page_failure(&config);
}

fn assert_exact_tall_source_text(source: &[u8]) {
    assert_exact_tall_source_text_with(source, &extraction_config());
}

fn assert_exact_tall_source_text_with(source: &[u8], config: &ExtractionConfig) {
    let document = extract(source, config);
    assert_image_text(&document, true);
    assert!(document.content.split_whitespace().eq(ORACLE.split_whitespace()));
    let pages = document.pages.as_ref().unwrap();
    assert!(pages[0].content.split_whitespace().eq(ORACLE.split_whitespace()));
}

#[test]
fn tall_png_predictor_recovers_all_source_words_in_order() {
    assert_exact_tall_source_text(TALL_PREDICTOR);
}

#[test]
fn tall_png_predictor_recovers_all_source_words_with_default_parameters() {
    let full = b"/DecodeParms << /Predictor 12 /Columns 1275 /Colors 1 /BitsPerComponent 8 >>";
    let short = b"/DecodeParms << /Predictor 12 /Columns 1275 >>";
    let positions = TALL_PREDICTOR
        .windows(full.len())
        .enumerate()
        .filter_map(|(index, window)| (window == full).then_some(index))
        .collect::<Vec<_>>();
    let [start] = positions.as_slice() else {
        panic!("the predictor fixture must have exactly one matching DecodeParms dictionary");
    };
    let mut abbreviated = TALL_PREDICTOR.to_vec();
    abbreviated[*start..*start + short.len()].copy_from_slice(short);
    abbreviated[*start + short.len()..*start + full.len()].fill(b' ');
    assert_exact_tall_source_text(&abbreviated);
}

#[test]
fn tall_lower_density_png_predictor_recovers_all_source_words_in_order() {
    assert_exact_tall_source_text(&lower_density_predictor());
}

fn lower_density_predictor() -> Vec<u8> {
    lower_density(TALL_PREDICTOR, (765, 7200))
}

/// Keep the exact encoded image and xref offsets; only the page and paint size change.
fn lower_density(source: &[u8], (width, height): (u32, u32)) -> Vec<u8> {
    let swaps = [
        ("/MediaBox [0 0 612 5760]", format!("/MediaBox [0 0 {width} {height}]")),
        ("q 612 0 0 5760 0 0 cm", format!("q {width} 0 0 {height} 0 0 cm")),
    ];
    let mut lower_density = source.to_vec();
    for (old, new) in swaps {
        let (old, new) = (old.as_bytes(), new.as_bytes());
        assert_eq!(old.len(), new.len());
        let mut positions = source
            .windows(old.len())
            .enumerate()
            .filter_map(|(index, window)| (window == old).then_some(index));
        let start = positions.next().expect("exact source geometry");
        assert!(positions.next().is_none());
        lower_density[start..start + new.len()].copy_from_slice(new);
    }
    lower_density
}

#[test]
fn tall_lower_density_plain_gray_flate_recovers_all_source_words_in_order() {
    const SOURCE_PIXELS: usize = 1275 * 12000;
    let mut pdf = lopdf::Document::load_mem(&lower_density_predictor()).expect("read exact synthetic source");
    let stream = pdf
        .get_object_mut((5, 0))
        .and_then(lopdf::Object::as_stream_mut)
        .expect("the source image stream");
    assert_eq!(stream.dict.get(b"Subtype").unwrap().as_name().unwrap(), b"Image");
    let samples = stream
        .get_plain_content_with_limit(SOURCE_PIXELS + 12000)
        .expect("decode the exact predictor source samples");
    assert_eq!(samples.len(), SOURCE_PIXELS);
    stream.set_plain_content(samples);
    stream.compress().expect("losslessly encode without prediction");
    assert_eq!(stream.dict.get(b"Filter").unwrap().as_name().unwrap(), b"FlateDecode");
    assert!(stream.dict.get(b"DecodeParms").is_err());
    let mut plain = Vec::new();
    pdf.save_to(&mut plain).expect("serialize the unpredicted source");
    assert_exact_tall_source_text(&plain);
}

#[test]
fn tall_inverted_indexed_scan_recovers_all_source_words_in_order() {
    let source = include_bytes!("../../../fixtures/repros/tall-scan-strips/indexed-inverted.pdf");
    assert_exact_tall_source_text(source);
}

const BELOW_FLOOR_DENSITY: (u32, u32) = (918, 8640);

fn configured(extra: serde_json::Value) -> ExtractionConfig {
    let mut value = serde_json::to_value(extraction_config()).expect("serialize base configuration");
    let (base, extra) = (value.as_object_mut().unwrap(), extra.as_object().unwrap());
    for (key, field) in extra {
        match (base.get_mut(key), field) {
            (Some(serde_json::Value::Object(base)), serde_json::Value::Object(field)) => base.extend(field.clone()),
            _ => {
                base.insert(key.clone(), field.clone());
            }
        }
    }
    serde_json::from_value(value).expect("merged configuration")
}

macro_rules! fixture_120 {
    ($name:literal) => {
        include_bytes!(concat!("../../../fixtures/repros/tall-scan-strips/", $name)).as_slice()
    };
}

#[test]
fn indexed_scan_rendered_at_120_dpi_recovers_every_source_word() {
    assert_exact_tall_source_text(fixture_120!("indexed-120.pdf"));
}

#[test]
fn neutral_rgb_scan_rendered_at_120_dpi_recovers_every_source_word() {
    assert_exact_tall_source_text(fixture_120!("neutral-rgb-120.pdf"));
}

#[test]
fn neutral_rgb_120_dpi_keeps_stock_when_four_reread_calls_cannot_be_reserved() {
    let mut config = extraction_config();
    config.ocr.as_mut().unwrap().security_limits =
        Some(serde_json::from_value(serde_json::json!({ "max_iterations": 7 })).unwrap());
    let document = extract(fixture_120!("neutral-rgb-120.pdf"), &config);
    assert!(!strip_warning(&document));
    assert!(!document.content.split_whitespace().eq(ORACLE.split_whitespace()));
}

#[test]
fn bilevel_and_jpeg_scans_rendered_at_120_dpi_keep_the_standard_floor_and_say_so() {
    let bilevel = extract(fixture_120!("bilevel-120.pdf"), &extraction_config());
    assert_bilevel_density_warning(&bilevel, 120);
    let jpeg = extract(fixture_120!("jpeg-120.pdf"), &extraction_config());
    assert!(!strip_warning(&jpeg));
    let warnings = not_used_warnings(&jpeg);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(!warnings[0].contains("one-bit grayscale"), "{warnings:?}");
}

#[test]
fn a_120_dpi_bilevel_scan_explains_the_source_density_refusal() {
    use sha2::{Digest, Sha256};

    let source = fixture_120!("bilevel-120.pdf");
    assert_eq!(
        hex::encode(Sha256::digest(source)),
        "a77555aab24bedb54f6c92142766e82e44114702609d59d04928551ce36a2b13"
    );
    let result = extract(source, &extraction_config());
    assert!(result.metadata.ocr_used);
    assert!(!strip_warning(&result));
    assert_bilevel_density_warning(&result, 120);
}

#[test]
fn tall_scans_below_the_density_floor_say_recovery_was_not_used() {
    for source in [TALL_PREDICTOR, NEUTRAL_RGB] {
        let document = extract(&lower_density(source, BELOW_FLOOR_DENSITY), &extraction_config());
        assert!(!strip_warning(&document));
        let warnings = not_used_warnings(&document);
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(!warnings[0].contains("one-bit grayscale"), "{warnings:?}");
    }
    let bilevel = extract(&lower_density(BILEVEL, BELOW_FLOOR_DENSITY), &extraction_config());
    assert_bilevel_density_warning(&bilevel, 100);
}

#[test]
fn fractional_bilevel_source_density_is_floored_below_the_minimum() {
    let source = lower_density(BILEVEL, (614, 5779));
    assert_bilevel_density_warning(&extract(&source, &extraction_config()), 149);
}

fn assert_bilevel_density_warning(document: &ExtractedDocument, dpi: u32) {
    assert!(!strip_warning(document));
    let warnings = not_used_warnings(document);
    assert_eq!(warnings.len(), 1, "expected one retained-read warning: {warnings:?}");
    let (_, reason) = warnings[0].split_once(": ").expect("a warning with a recovery reason");
    assert_eq!(
        reason,
        format!(
            "the {dpi} DPI one-bit grayscale Flate scan is below the 150 DPI strip-recovery minimum. \
             The text may be incomplete."
        ),
    );
}

#[test]
fn markdown_output_recovers_the_tall_scan_in_every_certified_encoding() {
    let config = configured(serde_json::json!({"output_format": "markdown"}));
    for source in [TALL, NEUTRAL_RGB, TALL_JPEG, TALL_PREDICTOR] {
        assert_exact_tall_source_text_with(source, &config);
    }
}

#[test]
fn strips_join_as_separate_paragraphs_and_markdown_reports_flat_text() {
    let plain = extract(TALL, &extraction_config());
    assert!(strip_warning(&plain));
    assert_eq!(plain.content.split("\n\n").count(), 40, "{:?}", plain.content);
    let markdown = extract(TALL, &configured(serde_json::json!({"output_format": "markdown"})));
    assert!(strip_warning(&markdown));
    assert!(
        markdown
            .processing_warnings
            .iter()
            .any(|warning| warning.message.contains("Markdown structure")),
        "{:?}",
        markdown.processing_warnings
    );
    assert!(
        !plain
            .processing_warnings
            .iter()
            .any(|w| w.message.contains("Markdown structure"))
    );
}

#[test]
fn markdown_output_with_an_uncertifiable_jpeg_keeps_the_typed_render_refusal() {
    let config: ExtractionConfig = serde_json::from_value(serde_json::json!({
        "use_cache": false,
        "output_format": "markdown",
        "ocr": {"backend": "tesseract", "language": ["eng"]},
    }))
    .expect("Markdown configuration");
    let below_floor = lower_density(TALL_JPEG, BELOW_FLOOR_DENSITY);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _slot = acquire_ocr_slot();
    let error = runtime
        .block_on(extract_public(
            ExtractInput::from_bytes(below_floor, "application/pdf", None),
            &config,
        ))
        .expect_err("a JPEG below the density floor cannot be certified");
    let xberg::XbergError::Parsing {
        source: Some(source), ..
    } = error
    else {
        panic!("expected the typed render refusal, got {error:?}");
    };
    let native = source.downcast_ref::<xberg_native_pdf::Error>().or_else(|| {
        source
            .source()
            .and_then(|cause| cause.downcast_ref::<xberg_native_pdf::Error>())
    });
    assert!(matches!(native, Some(xberg_native_pdf::Error::Image(_))));
}

#[test]
fn an_explicit_tesseract_page_mode_recovers_the_tall_scan() {
    let config = configured(serde_json::json!({"ocr": {"tesseract_config": {"psm": 3}}}));
    for source in [TALL, NEUTRAL_RGB, TALL_PREDICTOR] {
        let document = extract(source, &config);
        assert_image_text(&document, true);
        assert_eq!(
            document.metadata.additional.get("ocr_page_segmentation_modes"),
            Some(&serde_json::json!([{ "page_number": 1, "psm": 3 }]))
        );
    }
}

#[test]
fn a_configuration_that_blocks_strip_recovery_is_named_in_the_result() {
    let config = configured(serde_json::json!({"include_document_structure": true}));
    let document = extract(TALL, &config);
    assert!(!strip_warning(&document));
    let warning = document
        .processing_warnings
        .iter()
        .find(|warning| warning.message.contains("source-image strips were not used"))
        .expect("the skipped recovery is reported");
    assert!(warning.message.contains("document structure"), "{}", warning.message);
}

fn not_used_warnings(document: &ExtractedDocument) -> Vec<&str> {
    document
        .processing_warnings
        .iter()
        .map(|warning| warning.message.as_ref())
        .filter(|message| message.contains("source-image strips were not used"))
        .collect()
}

/// The key of one "OCR cache lookup" log line.
fn cache_key(line: &str) -> &str {
    line.split_once("xberg.cache.key=\"")
        .and_then(|(_, rest)| rest.split_once('"'))
        .map(|(key, _)| key)
        .unwrap_or_else(|| panic!("no cache key in {line}"))
}

#[test]
fn a_confident_tall_jpeg_read_reports_no_preprocessing_warning_cold_and_warm() {
    use sha2::{Digest, Sha256};

    const CACHE: &str = "XBERG_TEST_TALL_JPEG_WARNING_CACHE";
    if std::env::var_os(CACHE).is_none() {
        let cache = tempfile::tempdir().expect("isolated OCR cache");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "a_confident_tall_jpeg_read_reports_no_preprocessing_warning_cold_and_warm",
                "--nocapture",
            ])
            .env(CACHE, "1")
            .env("XBERG_CACHE_DIR", cache.path())
            .output()
            .expect("run cold and warm extraction in an isolated process");
        let report = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{report}");
        assert!(
            report.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
            "{report}"
        );
        let lookups: Vec<_> = report
            .lines()
            .filter(|line| line.contains("OCR cache lookup"))
            .collect();
        // Each extraction looks up the first read and then the read without binarization.
        let [cold, cold_second, warm, warm_second] = lookups.as_slice() else {
            panic!("expected four OCR cache lookups: {lookups:?}\n{report}");
        };
        for (cold, warm) in [(cold, warm), (cold_second, warm_second)] {
            assert!(cold.contains("xberg.cache.hit=false"), "{cold}");
            assert!(warm.contains("xberg.cache.hit=true"), "{warm}");
            assert_eq!(cache_key(cold), cache_key(warm), "{report}");
        }
        assert_ne!(cache_key(cold), cache_key(cold_second), "{report}");
        return;
    }

    tracing_subscriber::fmt()
        .with_ansi(false)
        .with_max_level(tracing::Level::DEBUG)
        .try_init()
        .expect("isolated cache lookup logging");
    assert_eq!(
        hex::encode(Sha256::digest(TALL_JPEG)),
        "c1d51612ea92e34e7ac0bac621fad1615d14508e4864402839478a45e6001da8"
    );
    // Call the PDF extractor directly to bypass the document cache and exercise cached OCR metadata. ~keep
    // Optional script retries can suppress OCR cache publication if their models fail. ~keep
    let config = configured(serde_json::json!({
        "use_cache": true,
        "output_format": "html",
        "security_limits": { "max_content_size": 192 * 1024 * 1024 },
        "ocr": {
            "backend_options": { "use_cache": true },
            "quality_thresholds": { "min_ocr_mean_confidence": 0.0 }
        },
    }));
    use xberg::extractors::pdf::PdfExtractor;
    use xberg::plugins::DocumentExtractor;

    let extractor = PdfExtractor;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("integration runtime");
    for _ in 0..2 {
        let input = ExtractInput::from_bytes(TALL_JPEG.to_vec(), "application/pdf", None);
        let document = runtime
            .block_on(extractor.extract(input, &config))
            .expect("extract with the real Tesseract backend");
        // The warning describes a read that lost text: Tesseract 5.5.5 reads this page from the
        // reduced render without fragmented noise, so the HTML output's unused strips are not
        // worth a warning (5.5.4's noisier read was). Plain and Markdown cover the warning itself.
        assert!(!strip_warning(&document));
        assert_eq!(not_used_warnings(&document), [] as [&str; 0]);
    }
}

/// The mixed route retries nothing for a scan its configuration keeps from strip recovery, and says why.
#[test]
fn the_mixed_route_names_the_configuration_that_blocked_strip_recovery() {
    let blocked = extract(
        MIXED,
        &configured(serde_json::json!({"include_document_structure": true})),
    );
    assert_eq!(blocked.extraction_method, Some(ExtractionMethod::Mixed));
    assert!(!strip_warning(&blocked));
    let warnings = not_used_warnings(&blocked);
    let [warning] = warnings.as_slice() else {
        panic!("expected one warning for the mixed scan, got {warnings:?}");
    };
    assert_eq!(
        *warning,
        "Page 2 was read from a 130 DPI render that OCR preprocessing reduced to 68 DPI and its \
         source-image strips were not used: per-element results or document structure were requested. \
         The text may be incomplete."
    );
    let allowed = extract(MIXED, &extraction_config());
    assert!(strip_warning(&allowed));
    assert_eq!(not_used_warnings(&allowed), Vec::<&str>::new());
}

/// A layout request whose pass soft-failed (its models are unavailable) has no detections to lose:
/// strip recovery stays on. The extraction runs in a child process with an empty offline model
/// cache, so the cache variables reach no other test.
#[cfg(feature = "layout-detection")]
#[test]
fn a_layout_request_whose_models_are_unavailable_still_recovers_the_tall_scan() {
    const CHILD: &str = "XBERG_TEST_LAYOUT_UNAVAILABLE_CHILD";
    if std::env::var_os(CHILD).is_none() {
        let empty_cache = tempfile::tempdir().expect("empty model cache");
        let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "a_layout_request_whose_models_are_unavailable_still_recovers_the_tall_scan",
            ])
            .args(["--test-threads=1", "--nocapture"])
            .env(CHILD, "1")
            .env_remove("HUGGINGFACE_HUB_CACHE")
            .env("HF_HOME", empty_cache.path())
            .env("HF_HUB_CACHE", empty_cache.path())
            .env("HF_HUB_OFFLINE", "1")
            // The layout manager reads `$XBERG_CACHE_DIR/layout` before the platform cache, and that
            // platform cache may already hold the models on CI or a developer machine. Point it at
            // the empty directory too, or the pass succeeds and this test proves nothing. ~keep
            .env("XBERG_CACHE_DIR", empty_cache.path())
            .output()
            .expect("run the child test");
        let report = String::from_utf8_lossy(&output.stdout).into_owned() + &String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{report}");
        assert!(
            report.contains("test result: ok. 1 passed; 0 failed; 0 ignored;"),
            "the child test did not run: {report}"
        );
        return;
    }
    let document = extract(
        TALL,
        &configured(serde_json::json!({"layout": {}, "output_format": "markdown"})),
    );
    assert!(
        document
            .processing_warnings
            .iter()
            .any(|warning| warning.source == "layout" && warning.message.contains("layout detection failed")),
        "{:?}",
        document.processing_warnings
    );
    assert_image_text(&document, true);
    assert_eq!(not_used_warnings(&document), Vec::<&str>::new());
}

/// Layout detection keeps the strips from running, so the page keeps the read of its downscaled
/// render and a warning says why.
#[cfg(all(feature = "layout-detection", feature = "paddle-ocr"))]
#[test]
fn a_tall_scan_read_with_layout_detection_names_why_strips_were_not_used() {
    let config = configured(serde_json::json!({"layout": {}, "output_format": "markdown"}));
    let document = extract(TALL, &config);
    let reasons: Vec<_> = document
        .processing_warnings
        .iter()
        .filter(|warning| warning.message.contains("source-image strips were not used"))
        .map(|warning| warning.message.as_ref())
        .collect();
    assert_eq!(
        reasons,
        [
            "Page 1 was read from a 130 DPI render that OCR preprocessing reduced to 68 DPI and its \
             source-image strips were not used: layout detection results are in use. The text may be incomplete."
        ],
        "{:?}",
        document.processing_warnings
    );
}

/// The render-failure fallback has no layout detections in scope, so a layout request alone keeps the
/// source strips from replacing the refused render. The page is then read by the retry on its
/// embedded image.
#[cfg(feature = "layout-detection")]
#[test]
fn a_layout_request_reads_the_refused_gray_jpeg_without_strips() {
    let config = configured(serde_json::json!({"layout": {}, "output_format": "markdown"}));
    let document = extract(TALL_JPEG, &config);
    assert!(!strip_warning(&document), "{:?}", document.processing_warnings);
    let actual = words(&document.content);
    let expected = words(ORACLE);
    assert_eq!(actual.len(), expected.len());
    // The retry misreads a few letters of one line, and which ones can differ between platforms. ~keep
    let matching = actual
        .iter()
        .zip(&expected)
        .filter(|(left, right)| left == right)
        .count();
    assert!(matching >= 430, "{matching} of {} words match in order", expected.len());
    for (source, part) in [
        ("ocr", "OCR was retried on the embedded image bytes"),
        ("layout", "image working budget"),
    ] {
        assert!(
            document
                .processing_warnings
                .iter()
                .any(|warning| warning.source == source && warning.message.contains(part)),
            "{:?}",
            document.processing_warnings
        );
    }
}
