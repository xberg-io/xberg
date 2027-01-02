#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime"
))]

use xberg::types::ImagePreprocessingConfig;
use xberg::{
    ExtractInput, ExtractionConfig, ImageExtractionConfig, OcrConfig, OcrMode, PdfBackend, PdfConfig, TesseractConfig,
};

#[tokio::test]
async fn scanned_pdf_recovers_pale_names_with_automatic_preprocessing() {
    // Synthetic 0.84-gray names over a native row, from the #4711 reproducer.
    let bytes = include_bytes!("fixtures/ocr/faint-scan-4711.pdf");
    let tessdata = tempfile::tempdir().expect("create isolated tessdata directory");
    std::fs::write(
        tessdata.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().expect("bundled fast English model"),
    )
    .expect("install the bundled model");

    let automatic = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::ScannedPages { min_confidence: 0.70 },
        images: Some(ImageExtractionConfig {
            target_dpi: Some(150),
            ..Default::default()
        }),
        pdf_options: Some(PdfConfig {
            backend: PdfBackend::Native,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(tessdata.path().to_path_buf()),
            backend_options: Some(serde_json::json!({ "use_cache": false })),
            tesseract_config: Some(TesseractConfig::default()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut explicit = automatic.clone();
    explicit.ocr.as_mut().unwrap().preprocessing = Some(ImagePreprocessingConfig {
        binarization_method: "otsu".into(),
        deskew: true,
        ..Default::default()
    });

    for (config, expected) in [(automatic, 1), (explicit, 0)] {
        let input = ExtractInput::from_bytes(bytes.as_slice(), "application/pdf", None);
        let response = xberg::extract(input, &config).await.expect("extract synthetic scan");
        assert!(response.errors.is_empty());
        assert_eq!(response.results.len(), 1);
        let words = response.results[0]
            .content
            .split(|character: char| !character.is_ascii_alphabetic());
        for (marker, count) in [
            ("committee", 1),
            ("appendix", 1),
            ("smith", expected),
            ("jones", expected),
        ] {
            assert_eq!(
                words.clone().filter(|word| word.eq_ignore_ascii_case(marker)).count(),
                count,
                "{marker}"
            );
        }
    }
}
