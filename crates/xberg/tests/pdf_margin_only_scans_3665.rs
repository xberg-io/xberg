//! A document whose every page is a scan with native text in its margins only goes to OCR in one
//! whole-document read, and keeps the words of its native header and footer once on each page.
#![cfg(all(
    feature = "pdf",
    feature = "ocr",
    feature = "tokio-runtime",
    feature = "bundle-tessdata-eng"
))]

use sha2::{Digest, Sha256};
use xberg::{ExtractInput, ExtractionConfig, OcrConfig, OutputFormat, PageConfig};

const SCAN_ONLY: &[u8] = include_bytes!("fixtures/pdf_margin_only_scans_3665/scan-only.pdf");
const MARKED: &[u8] = include_bytes!("fixtures/pdf_margin_only_scans_3665/marked.pdf");
const REPEATED: &[u8] = include_bytes!("fixtures/pdf_margin_only_scans_3665/repeated.pdf");
const REPEATED_SCANS: &[u8] = include_bytes!("fixtures/pdf_margin_only_scans_3665/repeated-scans.pdf");
const HEADER: &str = "************************* Running header of a sample page *************************";
const FOOTER: [&str; 5] = ["kestrelquorum", "amberlynx", "harborfinch", "copperwren", "tidewater"];

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_lowercase)
        .collect()
}

fn count(words: &[String], word: &str) -> usize {
    words.iter().filter(|candidate| *candidate == word).count()
}

async fn read(pdf: &[u8]) -> xberg::ExtractedDocument {
    let tessdata = tempfile::tempdir().unwrap();
    let model = xberg_tesseract::bundled_eng_traineddata().expect("bundled English model");
    assert_eq!(
        hex::encode(Sha256::digest(model)),
        "7d4322bd2a7749724879683fc3912cb542f19906c83bcc1a52132556427170b2"
    );
    std::fs::write(tessdata.path().join("eng.traineddata"), model).unwrap();
    let output = xberg::extract(
        ExtractInput::from_bytes(pdf.to_vec(), "application/pdf", None),
        &ExtractionConfig {
            // The assertions count the rows of the page. Markdown, the default, also removes the
            // running footer as page furniture and reflows the band rows into one paragraph. ~keep
            output_format: OutputFormat::Plain,
            use_cache: false,
            pages: Some(PageConfig {
                extract_pages: true,
                ..Default::default()
            }),
            ocr: Some(OcrConfig {
                backend: "tesseract".into(),
                language: vec!["eng".into()],
                tessdata_path: Some(tessdata.path().to_owned()),
                // No Tesseract settings: the check that a page is one picture of prose runs only for
                // the stock Tesseract read. ~keep
                ..Default::default()
            }),
            ..Default::default()
        },
    )
    .await
    .expect("extract the synthetic scans");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let [document] = <[_; 1]>::try_from(output.results).unwrap();
    document
}

#[tokio::test]
async fn a_document_of_margin_only_scans_prints_each_band_word_once() {
    let document = read(SCAN_ONLY).await;
    let pages = document.pages.as_deref().expect("page output requested");
    assert_eq!(pages.len(), 3);
    for page in pages {
        let found = words(&page.content);
        assert!(
            count(&found, "committee") >= 1,
            "the scan body is read: {:?}",
            page.content
        );
        // The OCR read lacks the asterisks of the native header: the native line prints whole and the
        // OCR row that lacks them leaves.
        assert_eq!(
            page.content.lines().filter(|line| line.trim() == HEADER).count(),
            1,
            "the native header prints whole: {:?}",
            page.content
        );
        for word in ["running", "header", "sample"] {
            assert_eq!(count(&found, word), 1, "header word {word} once: {:?}", page.content);
        }
        for word in FOOTER {
            assert_eq!(count(&found, word), 1, "footer word {word} once: {:?}", page.content);
        }
    }
}

/// A native first page sends only the scans after it to OCR, so they take the selected-page read and
/// not the whole-document read of the test above.
#[tokio::test]
async fn a_scan_after_a_native_page_keeps_its_native_band_rows_whole_and_drops_their_ocr_twins() {
    let document = read(MARKED).await;
    let pages = document.pages.as_deref().expect("page output requested");
    assert_eq!(pages.len(), 3);
    for page in &pages[1..] {
        let rows = |row: &str| page.content.lines().filter(|line| line.trim() == row).count();
        assert!(
            count(&words(&page.content), "committee") >= 1,
            "the scan body is read: {:?}",
            page.content
        );
        assert_eq!(rows(HEADER), 1, "the native header prints whole: {:?}", page.content);
        assert_eq!(
            rows("Total 500*"),
            1,
            "the native row keeps its mark: {:?}",
            page.content
        );
        for twin in ["Running header of a sample page", "Total 500", "500*"] {
            assert_eq!(rows(twin), 0, "no OCR twin or cut row {twin:?}: {:?}", page.content);
        }
    }
}

/// Two equal native band rows on a scan after a native page: each pairs with one of the two equal
/// OCR rows of the page, and both OCR rows leave the structured page, one for one.
#[tokio::test]
async fn two_equal_band_rows_of_a_scan_take_their_two_equal_ocr_twins_through_extract() {
    let document = read(REPEATED).await;
    let pages = document.pages.as_deref().expect("page output requested");
    assert_eq!(pages.len(), 3);
    for page in &pages[1..] {
        let rows = |row: &str| page.content.lines().filter(|line| line.trim() == row).count();
        assert!(
            count(&words(&page.content), "committee") >= 1,
            "the scan body is read: {:?}",
            page.content
        );
        assert_eq!(rows("Page 7."), 2, "both native rows print whole: {:?}", page.content);
        assert_eq!(rows("Page 7"), 0, "both OCR twins leave: {:?}", page.content);
    }
}

/// Two equal native band rows and a body row of the same words on every page of a document of scans.
/// The structured page of the whole-document read keeps only the body row, while its OCR text holds all
/// three: the two OCR twins leave and the body row stays.
#[tokio::test]
async fn a_document_of_scans_drops_the_twins_of_two_equal_band_rows_and_keeps_an_equal_body_row() {
    let document = read(REPEATED_SCANS).await;
    let pages = document.pages.as_deref().expect("page output requested");
    assert_eq!(pages.len(), 3);
    for page in pages {
        let rows = |row: &str| page.content.lines().filter(|line| line.trim() == row).count();
        assert!(
            count(&words(&page.content), "committee") >= 1,
            "the scan body is read: {:?}",
            page.content
        );
        assert_eq!(rows("Page 7."), 2, "both native rows print whole: {:?}", page.content);
        assert_eq!(
            rows("Page 7"),
            1,
            "the body row stays, the twins leave: {:?}",
            page.content
        );
    }
}
