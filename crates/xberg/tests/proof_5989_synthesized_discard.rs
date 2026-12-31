#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng",
    paddle_ocr
))]

mod helpers;

use sha2::{Digest, Sha256};
use xberg::core::config::OcrQualityThresholds;
use xberg::types::ExtractionMethod;
use xberg::{ExtractionConfig, OcrConfig, OutputFormat, PageConfig};

const PHOTO: &[u8] = include_bytes!("fixtures/pdf/discarded-noise-2312/photo-title.pdf");

#[test]
fn discarded_automatic_ocr_preserves_the_native_photo_title_and_its_structure() {
    assert_eq!(
        hex::encode(Sha256::digest(PHOTO)),
        "d9c21380343a4c9d512eb590f67958e3ff16098edf18b9d9b9f8e84a174639b0"
    );
    let models = bundled_model();
    let extract =
        |config: &ExtractionConfig| helpers::extract_bytes_document_blocking(PHOTO, "application/pdf", config).unwrap();
    let cases =
        [("plain", OutputFormat::Plain), ("markdown", OutputFormat::Markdown)].map(|(format, output_format)| {
            let config = discard_noise_config(models.path(), output_format);
            let forced = read_stock_policy("photo", format, "force", PHOTO, &config, xberg::OcrMode::Force);
            let auto = read_stock_policy("photo", format, "auto", PHOTO, &config, xberg::OcrMode::Auto);
            (config, forced, auto)
        });
    for (config, forced, auto) in cases {
        let native = extract(&ExtractionConfig {
            ocr_mode: xberg::OcrMode::Disabled,
            ..config
        });
        let forced = forced.expect("photo Force OCR returned a document");
        let auto = auto.expect("photo Auto OCR returned a document");
        assert_eq!(native.content.trim(), "SECTION TITLE");
        assert_eq!(forced.extraction_method, Some(ExtractionMethod::Ocr));
        assert!(forced.content.trim().is_empty());
        assert!(forced.pages[0].content.trim().is_empty());
        assert!(
            auto.processing_warnings
                .iter()
                .any(|w| { w.source == "ocr" && w.message.contains("discard_suspected_ocr_noise is enabled") })
        );
        assert_eq!(auto.extraction_method, Some(ExtractionMethod::Native));
        assert_eq!(auto.metadata.ocr_used, native.metadata.ocr_used);
        assert_eq!(auto.content, native.content);
        assert_eq!(auto.pages[0].content, native.pages[0].content);
        assert_eq!(
            serde_json::to_value(&auto.document).unwrap(),
            serde_json::to_value(&native.document).unwrap()
        );
    }
}

#[test]
fn a_same_colour_native_title_does_not_replace_discarded_ocr() {
    const SOURCE: &[u8] = include_bytes!("fixtures/pdf/discarded-noise-2312/same-colour-title.pdf");
    assert_eq!(
        hex::encode(Sha256::digest(SOURCE)),
        "3ff8d471039963ace93f29358ca95f5ed289e944a3336e6c13a9102bb685b5f9"
    );
    let models = bundled_model();
    let config = discard_noise_config(models.path(), OutputFormat::Plain);
    let extract = |config: &ExtractionConfig| {
        helpers::extract_bytes_document_blocking(SOURCE, "application/pdf", config).unwrap()
    };
    let native = extract(&ExtractionConfig {
        ocr_mode: xberg::OcrMode::Disabled,
        ..config.clone()
    });
    assert_eq!(native.content.trim(), "SECTION TITLE");
    let forced = read_stock_policy("same_colour", "plain", "force", SOURCE, &config, xberg::OcrMode::Force);
    let auto = read_stock_policy("same_colour", "plain", "auto", SOURCE, &config, xberg::OcrMode::Auto);
    let auto = auto.expect("same-colour Auto OCR returned a document");
    assert!(auto.processing_warnings.iter().any(|warning| {
        warning.source == "ocr" && warning.message.contains("discard_suspected_ocr_noise is enabled")
    }));
    assert_eq!(auto.extraction_method, Some(ExtractionMethod::Ocr));
    assert!(auto.content.trim().is_empty());
    assert!(auto.pages[0].content.trim().is_empty());
    let forced = forced.expect("same-colour Force OCR returned a document");
    assert_eq!(forced.extraction_method, Some(ExtractionMethod::Ocr));
    assert!(forced.content.trim().is_empty());
    assert!(forced.pages[0].content.trim().is_empty());
}

#[test]
fn disabling_discard_keeps_ocr_noise() {
    let models = bundled_model();
    let mut config = discard_noise_config(models.path(), OutputFormat::Plain);
    config.ocr_mode = xberg::OcrMode::Force;
    config.ocr.as_mut().unwrap().quality_thresholds = Some(OcrQualityThresholds {
        discard_suspected_ocr_noise: false,
        prune_symbol_noise_lines: false,
        ..OcrQualityThresholds::default()
    });
    let result = helpers::extract_bytes_document_blocking(PHOTO, "application/pdf", &config).unwrap();
    assert_eq!(result.extraction_method, Some(ExtractionMethod::Ocr));
    assert!(
        result.pages[0]
            .content
            .lines()
            .filter(|line| !line.trim().is_empty())
            .count()
            >= 100
    );
    assert!(!result.processing_warnings.iter().any(|warning| {
        warning.source == "ocr" && warning.message.contains("discard_suspected_ocr_noise is enabled")
    }));
}

fn read_stock_policy(
    fixture: &str,
    format: &str,
    route: &str,
    source: &[u8],
    config: &ExtractionConfig,
    ocr_mode: xberg::OcrMode,
) -> xberg::Result<xberg::ExtractedDocument> {
    eprintln!("proof5989 begin fixture={fixture} format={format} route={route}");
    let result = helpers::extract_bytes_document_blocking(
        source,
        "application/pdf",
        &ExtractionConfig {
            ocr_mode,
            ..config.clone()
        },
    );
    if let Ok(document) = &result {
        let method = match document.extraction_method {
            Some(ExtractionMethod::Native) => "native",
            Some(ExtractionMethod::Ocr) => "ocr",
            _ => "other",
        };
        let empty_pages = document
            .pages
            .iter()
            .filter(|page| page.content.trim().is_empty())
            .count();
        let failures = document.ocr_page_failures.len();
        let warnings = document
            .processing_warnings
            .iter()
            .filter(|warning| {
                warning.source == "ocr" && warning.message.contains("discard_suspected_ocr_noise is enabled")
            })
            .count();
        eprintln!(
            "proof5989 end fixture={fixture} format={format} route={route} result=ok method={method} empty={} pages={} empty_pages={empty_pages} failures={failures} discard_warnings={warnings}",
            document.content.trim().is_empty(),
            document.pages.len(),
        );
    } else {
        eprintln!("proof5989 end fixture={fixture} format={format} route={route} result=error");
    }
    result
}

fn bundled_model() -> tempfile::TempDir {
    let models = tempfile::tempdir().unwrap();
    let eng = xberg_tesseract::bundled_eng_traineddata().expect("bundled English OCR model");
    assert_eq!(
        hex::encode(Sha256::digest(eng)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(models.path().join("eng.traineddata"), eng).unwrap();
    models
}

fn discard_noise_config(models: &std::path::Path, output_format: OutputFormat) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        output_format,
        include_document_structure: true,
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.into()),
            quality_thresholds: Some(OcrQualityThresholds {
                discard_suspected_ocr_noise: true,
                ..Default::default()
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}
