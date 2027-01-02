//! The pale text of a screenshot must be read beside its black text, also when the screenshot is an
//! attachment of an Outlook message (#5203).
#![cfg(all(
    feature = "ocr",
    feature = "email",
    feature = "ocr-tesseract-bundled-eng",
    feature = "tokio-runtime",
    not(target_arch = "wasm32")
))]

mod helpers;

use helpers::extract_bytes_document_blocking;
use sha2::{Digest, Sha256};
use std::io::{Cursor, Write};
use xberg::{ExtractionConfig, OcrConfig, OutputFormat};

const SCREENSHOT: &[u8] = include_bytes!("fixtures/ocr_pale_text_5203/code-editor.png");
const SCREENSHOT_SHA256: &str = "5c97edacb273f437ef41bd086d36d2005910beba921217ac90b5e2276fa2ff6c";

/// Comments of the screenshot, which one threshold for the whole picture turns white.
const PALE_LINES: [&str; 5] = [
    "The ledger lists every copper shipment of the season",
    "Lanterns are counted twice before the harbour closes",
    "A missing crate is written beside the captain's name",
    "November payments arrive on the second Thursday",
    "Nobody opens the warehouse without both keys",
];
/// Black text, which every read holds.
const BLACK_TEXT: [&str; 3] = ["weigh(crates,", "sum(crates)", "return"];

fn bundled_model() -> tempfile::TempDir {
    let models = tempfile::tempdir().unwrap();
    let english = xberg_tesseract::bundled_eng_traineddata().expect("bundled English");
    std::fs::write(models.path().join("eng.traineddata"), english).unwrap();
    models
}

/// An Outlook message with the screenshot as its one attachment.
fn message() -> Vec<u8> {
    let utf16 = |text: &str| -> Vec<u8> { text.encode_utf16().flat_map(u16::to_le_bytes).collect() };
    let attachment = "/__attach_version1.0_#00000000";
    let mut file = cfb::CompoundFile::create(Cursor::new(Vec::new())).unwrap();
    file.create_storage(attachment).unwrap();
    for (path, data) in [
        ("/__substg1.0_0037001F".to_owned(), utf16("The editor")),
        ("/__substg1.0_1000001F".to_owned(), utf16("See the attached picture.")),
        (format!("{attachment}/__substg1.0_3707001F"), utf16("code-editor.png")),
        (format!("{attachment}/__substg1.0_370E001F"), utf16("image/png")),
        (format!("{attachment}/__substg1.0_37010102"), SCREENSHOT.to_vec()),
    ] {
        file.create_stream(path).unwrap().write_all(&data).unwrap();
    }
    file.flush().unwrap();
    file.into_inner().into_inner()
}

fn assert_reads_all_the_text(bytes: &[u8], mime_type: &str) {
    let models = bundled_model();
    let config = ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ocr: Some(OcrConfig {
            tessdata_path: Some(models.path().to_path_buf()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let content = extract_bytes_document_blocking(bytes, mime_type, &config)
        .unwrap()
        .content;
    let words = content.split_whitespace().collect::<Vec<_>>().join(" ");
    let missing: Vec<_> = PALE_LINES
        .iter()
        .chain(&BLACK_TEXT)
        .filter(|text| !words.contains(**text))
        .collect();
    assert!(missing.is_empty(), "{missing:?} missing from:\n{content}");
    for line in PALE_LINES {
        assert_eq!(
            words.matches(line).count(),
            1,
            "{line:?} is not read once in:\n{content}"
        );
    }
}

#[test]
fn the_screenshot_is_the_checked_in_one() {
    assert_eq!(hex::encode(Sha256::digest(SCREENSHOT)), SCREENSHOT_SHA256);
}

#[test]
fn pale_text_of_a_screenshot_is_read_beside_its_black_text() {
    assert_reads_all_the_text(SCREENSHOT, "image/png");
}

#[test]
fn pale_text_of_a_screenshot_attached_to_an_outlook_message_is_read() {
    assert_reads_all_the_text(&message(), "application/vnd.ms-outlook");
}
