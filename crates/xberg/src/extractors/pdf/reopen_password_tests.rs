//! The script and picture-layer passes reopen the source bytes themselves; a reopen that drops
//! `pdf_options.passwords` makes each pass behave as if the document had nothing to judge (#3807).
//! Every test compares a user-password PDF opened with the password against the same PDF
//! unencrypted, and against the password withheld.

use super::ink_probe::contradicted_pages;
use super::unreadable_script::{NativeLayer, native_script_pages, retain_unreadable_script_pages};
use crate::core::config::{ExtractionConfig, PdfConfig};
use crate::types::PageBoundary;

const ONE_PAGE: &[u8] = include_bytes!("../../../tests/fixtures/pdf/khmer-cluster-2536/cluster-complete-mapped.pdf");
const SCAN_WITH_OVERLAY: &[u8] =
    include_bytes!("../../../tests/fixtures/pdf/khmer-cluster-2536/scanned-english-khmer-overlay.pdf");
const PASSWORD: &str = "secret";
const ARABIC: &str = "ثخغ غػصبا تثرعا عظثبسثس ثخغ ظصج شازض ثخغ ؽثدؼثظ";

const KHMER_MARKED: &str = concat!(
    "ខ្ញុំ\u{FFFD}\u{FFFD}\u{FFFD} ស្រលាញ់\u{FFFD}\u{FFFD}\u{FFFD} ",
    "ប្រទេស\u{FFFD}\u{FFFD}\u{FFFD} កម្ពុជា\u{FFFD}\u{FFFD}\u{FFFD} ",
    "សួស្តី\u{FFFD}\u{FFFD}\u{FFFD} ភ្នំពេញ\u{FFFD}\u{FFFD}\u{FFFD}",
);

fn encrypted(source: &[u8]) -> bytes::Bytes {
    let mut document = lopdf::Document::load_mem(source).expect("the source PDF loads");
    let id = lopdf::Object::String(vec![7; 16], lopdf::StringFormat::Hexadecimal);
    document.trailer.set("ID", vec![id.clone(), id]);
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &document,
        owner_password: "owner",
        user_password: PASSWORD,
        key_length: 128,
        permissions: lopdf::Permissions::PRINTABLE,
    })
    .expect("the encryption state builds");
    document.encrypt(&state).expect("the document encrypts");
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("the document serializes");
    bytes::Bytes::from(bytes)
}

/// The three inputs every test compares: the document unencrypted, and encrypted with and without
/// the password configured.
fn variants(source: &[u8]) -> [(&'static str, bytes::Bytes, Option<&'static str>); 3] {
    [
        ("plain", bytes::Bytes::copy_from_slice(source), None),
        ("password", encrypted(source), Some(PASSWORD)),
        ("no password", encrypted(source), None),
    ]
}

fn config(passwords: Option<&str>) -> ExtractionConfig {
    ExtractionConfig {
        ocr: Some(crate::OcrConfig {
            language: vec!["eng".to_string()],
            ..Default::default()
        }),
        pdf_options: Some(PdfConfig {
            passwords: passwords.map(|password| vec![password.to_string()]),
            ..PdfConfig::default()
        }),
        ..Default::default()
    }
}

/// An Arabic layer with a lost-glyph marker after every word: no sign structure vouches for it.
fn marked_arabic() -> String {
    ARABIC
        .split(' ')
        .map(|word| format!("{word}\u{FFFD}\u{FFFD}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn one_page(page: &str) -> (String, Vec<PageBoundary>) {
    (
        page.to_string(),
        vec![PageBoundary {
            byte_start: 0,
            byte_end: page.len(),
            page_number: 1,
        }],
    )
}

/// Asserts the password variant matches the unencrypted one and the withheld variant differs.
fn assert_password_matters<T: PartialEq + std::fmt::Debug>(results: [(&str, T); 3]) {
    let [(_, plain), (_, with), (_, without)] = results;
    assert_eq!(
        with, plain,
        "the configured password reads the document as if it were open"
    );
    assert_ne!(
        without, plain,
        "the control: without the password the pass sees nothing"
    );
}

#[tokio::test]
async fn the_ink_probe_opens_a_user_password_pdf_with_the_configured_password() {
    let (text, boundaries) = one_page(&marked_arabic());
    let mut results = Vec::new();
    for (name, content, passwords) in variants(ONE_PAGE) {
        let mut config = config(passwords);
        config.security_limits = Some(crate::extractors::security::SecurityLimits {
            max_content_size: 1,
            ..Default::default()
        });
        let decision = super::ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(1), &Default::default());
        let outcome = contradicted_pages(
            &decision,
            NativeLayer {
                text: &text,
                boundaries: Some(&boundaries),
                page_count: Some(1),
            },
            &content,
            &config,
            None,
        )
        .await
        .expect("the probe does not fail");
        let warnings: Vec<_> = outcome.warnings.iter().map(|warning| warning.message.clone()).collect();
        results.push((name, (outcome.reads.is_some(), warnings)));
    }
    let [(_, (plain_reads, _)), ..] = &results[..] else {
        unreachable!()
    };
    assert!(plain_reads, "the control: the unencrypted page is probed");
    let [a, b, c] = <[_; 3]>::try_from(results).unwrap();
    assert_password_matters([a, b, c]);
}

#[test]
fn the_script_filter_opens_a_user_password_pdf_with_the_configured_password() {
    let (text, boundaries) = one_page(KHMER_MARKED);
    let mut results = Vec::new();
    for (name, content, passwords) in variants(ONE_PAGE) {
        let mut decision = super::ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(1), &Default::default());
        let warnings = retain_unreadable_script_pages(
            &mut decision,
            NativeLayer {
                text: &text,
                boundaries: Some(&boundaries),
                page_count: Some(1),
            },
            &content,
            &config(passwords),
            &[],
        );
        let warnings: Vec<_> = warnings.into_iter().map(|warning| warning.message).collect();
        results.push((name, (decision.failing_pages, warnings)));
    }
    let [a, b, c] = <[_; 3]>::try_from(results).unwrap();
    assert_password_matters([a, b, c]);
}

#[test]
fn the_native_script_pass_opens_a_user_password_pdf_with_the_configured_password() {
    let (text, boundaries) = one_page(KHMER_MARKED);
    let mut results = Vec::new();
    for (name, content, passwords) in variants(ONE_PAGE) {
        let decision = super::ocr::evaluate_per_page_ocr(&text, Some(&boundaries), Some(1), &Default::default());
        let mut config = config(passwords);
        config.ocr.as_mut().unwrap().language = vec!["khm".to_string()];
        let marked = native_script_pages(&decision, &text, Some(&boundaries), &content, &config);
        results.push((name, marked));
    }
    let [a, b, c] = <[_; 3]>::try_from(results).unwrap();
    assert_password_matters([a, b, c]);
}

#[tokio::test]
async fn the_picture_layer_read_opens_a_user_password_pdf_with_the_configured_password() {
    let (text, boundaries) = one_page("");
    let mut results = Vec::new();
    for (name, content, passwords) in variants(SCAN_WITH_OVERLAY) {
        let pages = super::picture_layer::read_retained_picture_pages(
            &content,
            &text,
            &boundaries,
            &[1],
            None,
            &config(passwords),
        )
        .await
        .expect("the picture pass does not fail");
        results.push((name, pages.keys().copied().collect::<Vec<_>>()));
    }
    let [a, b, c] = <[_; 3]>::try_from(results).unwrap();
    assert_password_matters([a, b, c]);
}
