//! A scanned page whose second OCR read is made on a smaller raster than the first prints every
//! word once.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng"
))]

use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OcrMode};

/// The words `pdf_second_read_scale/make.py` paints.
const WORDS: [&str; 20] = [
    "harbor", "meadow", "council", "library", "garden", "bicycle", "painter", "orchard", "window", "bridge", "lantern",
    "festival", "schedule", "winter", "market", "teacher", "museum", "river", "station", "village",
];

async fn painted_words(pdf: &[u8]) -> usize {
    let tessdata = tempfile::tempdir().unwrap();
    let model = xberg_tesseract::bundled_eng_traineddata().expect("bundled English model");
    std::fs::write(tessdata.path().join("eng.traineddata"), model).unwrap();
    let config = ExtractionConfig {
        use_cache: false,
        ocr_mode: OcrMode::Force,
        ocr: Some(OcrConfig {
            backend: "tesseract".into(),
            language: vec!["eng".into()],
            tessdata_path: Some(tessdata.path().to_owned()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let input = ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None);
    let output = xberg::extract(input, &config).await.expect("OCR extraction");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let [document] = <[_; 1]>::try_from(output.results).unwrap();
    document
        .content
        .split(|character: char| !character.is_alphabetic())
        .filter(|word| WORDS.contains(&word.to_lowercase().as_str()))
        .count()
}

/// The `-colour` twin differs by one small coloured picture, which shrinks the raster of the second
/// read only.
async fn assert_each_page_prints_once(grey: &[u8], coloured: &[u8], painted: usize) {
    assert_eq!(painted_words(grey).await, painted, "the grey page");
    assert_eq!(
        painted_words(coloured).await,
        painted,
        "the page with the coloured picture"
    );
}

macro_rules! prints_once {
    ($name:ident, $points:literal, $painted:literal) => {
        #[tokio::test]
        async fn $name() {
            assert_each_page_prints_once(
                include_bytes!(concat!("fixtures/pdf_second_read_scale/text-", $points, ".pdf")),
                include_bytes!(concat!(
                    "fixtures/pdf_second_read_scale/text-",
                    $points,
                    "-colour.pdf"
                )),
                $painted,
            )
            .await;
        }
    };
}

prints_once!(a_9pt_page_prints_once_with_a_coloured_picture, "9pt", 532);
prints_once!(an_11pt_page_prints_once_with_a_coloured_picture, "11pt", 384);
prints_once!(a_14pt_page_prints_once_with_a_coloured_picture, "14pt", 225);
prints_once!(an_18pt_page_prints_once_with_a_coloured_picture, "18pt", 133);
