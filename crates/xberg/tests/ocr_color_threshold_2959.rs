#![cfg(all(feature = "ocr", feature = "ocr-tesseract-bundled-eng"))]

use xberg::{ExtractInput, ExtractionConfig, OcrConfig, TesseractConfig};

async fn read(image: &[u8], tesseract_config: Option<TesseractConfig>) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            tesseract_config,
            ..Default::default()
        }),
        ..Default::default()
    };
    let extracted = xberg::extract(ExtractInput::from_bytes(image.to_vec(), "image/png", None), &config)
        .await
        .unwrap();
    assert!(extracted.errors.is_empty(), "{:?}", extracted.errors);
    let [document] = extracted.results.as_slice() else {
        panic!("expected one extracted image");
    };
    document.content.clone()
}

#[tokio::test]
async fn standalone_calendar_retains_words_inside_colored_events() {
    // Public synthetic calendar from #2959, rendered with the issue's Arial font. ~keep
    let image = include_bytes!("fixtures/ocr_color_calendar_2959.png");
    let explicit_otsu = read(image, Some(TesseractConfig::default())).await;
    let recovered_words = |text: &str| {
        let text = text.to_ascii_lowercase();
        ["dredge", "quarry", "orchard", "outreach", "library", "roadmap"]
            .into_iter()
            .filter(|word| {
                text.split(|ch: char| !ch.is_ascii_alphabetic())
                    .any(|token| token == *word)
            })
            .count()
    };
    // Tesseract 5.5.5 reads the first event ("Harbor Dredge") under the explicit Otsu threshold
    // and still loses the rest; 5.5.4 lost all of them. ~keep
    let otsu_recovered = recovered_words(&explicit_otsu);
    assert!(
        otsu_recovered <= 1,
        "explicit Otsu recovered {otsu_recovered}/6: {explicit_otsu}"
    );
    let content = read(image, None).await;
    let recovered = recovered_words(&content);
    assert!(recovered >= 4, "recovered {recovered}/6 event words: {content}");
}

#[tokio::test]
async fn standalone_clean_table_keeps_its_ordinary_read() {
    let image = include_bytes!("fixtures/ocr_dot_leader_2503/clean_table.png");
    let ordinary = read(image, None).await;
    let explicit_otsu = read(image, Some(TesseractConfig::default())).await;
    assert!(ordinary.split_whitespace().count() >= 5, "{ordinary}");
    assert_eq!(ordinary, explicit_otsu);
}

#[tokio::test]
async fn standalone_colored_library_preserves_the_known_good_otsu_read() {
    let image = include_bytes!("fixtures/ocr_color_library_2959.png");
    let explicit_otsu = read(image, Some(TesseractConfig::default())).await;
    assert_eq!(
        explicit_otsu.split_whitespace().collect::<Vec<_>>().join(" "),
        "Public library schedule Reading room opens Monday Visitors are welcome"
    );
    assert_eq!(read(image, None).await, explicit_otsu);
}
