//! The gray-JPEG render recovery reopens the source with the configured passwords (#4575).

use super::{FailedOcrRun, try_gray_jpeg_render_recovery};
use crate::core::config::{ExtractionConfig, OcrConfig, OutputFormat, PageConfig, PdfConfig};
use crate::extractors::pdf::ocr::rendering::render_selected_pages_with_dpi;
use crate::extractors::security::SecurityLimits;

const TALL_JPEG: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../fixtures/repros/tall-scan-strips/jpeg-tall.pdf"
));

/// `source` encrypted with the user password `secret` (RC4-128).
fn encrypted(source: &[u8]) -> bytes::Bytes {
    let mut document = lopdf::Document::load_mem(source).expect("the source loads");
    let id = lopdf::Object::String(vec![7; 16], lopdf::StringFormat::Hexadecimal);
    document.trailer.set("ID", vec![id.clone(), id]);
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &document,
        owner_password: "owner",
        user_password: "secret",
        key_length: 128,
        permissions: lopdf::Permissions::PRINTABLE,
    })
    .expect("encryption state");
    document.encrypt(&state).expect("encrypt");
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("save");
    bytes::Bytes::from(bytes)
}

fn config(passwords: Option<Vec<String>>) -> ExtractionConfig {
    ExtractionConfig {
        use_cache: false,
        output_format: OutputFormat::Plain,
        ocr: Some(OcrConfig::default()),
        pages: Some(PageConfig {
            extract_pages: true,
            ..Default::default()
        }),
        pdf_options: passwords.map(|passwords| PdfConfig {
            passwords: Some(passwords),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// A two-page copy of [`TALL_JPEG`] so a page limit changes the reopened page count.
fn two_page_tall_jpeg() -> Vec<u8> {
    let mut pdf = lopdf::Document::load_mem(TALL_JPEG).expect("the fixture loads");
    let first = pdf.get_pages()[&1];
    let page = pdf.get_dictionary(first).expect("one page").clone();
    let parent = page.get(b"Parent").and_then(|p| p.as_reference()).expect("page parent");
    let second = pdf.add_object(page.clone());
    let pages = pdf.get_object_mut(parent).unwrap().as_dict_mut().unwrap();
    pages
        .get_mut(b"Kids")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(second.into());
    pages.set("Count", 2);
    let mut bytes = Vec::new();
    pdf.save_to(&mut bytes).expect("save two-page fixture");
    bytes
}

fn budget_refused_run() -> FailedOcrRun {
    let content = bytes::Bytes::from_static(TALL_JPEG);
    let (document, _, rotations) = super::open_pdf_for_full_ocr(&content).expect("the fixture opens");
    let limits = SecurityLimits {
        max_content_size: 16 * 1024 * 1024,
        ..Default::default()
    };
    let (_, mut failures, _) = render_selected_pages_with_dpi(&document, &rotations, &[0], &limits, None, None);
    assert_eq!(failures.len(), 1, "the tall gray JPEG render must refuse the budget");
    failures.pop().expect("one failure").1.into()
}

#[tokio::test]
#[serial_test::serial]
async fn the_gray_jpeg_render_recovery_admits_default_settings_without_an_ocr_section() {
    crate::plugins::ensure_ocr_backends_initialized(crate::plugins::set::default_plugin_set());
    let failed = budget_refused_run();
    let plain = bytes::Bytes::from_static(TALL_JPEG);
    let config = ExtractionConfig {
        use_cache: false,
        ..Default::default()
    };
    let text = try_gray_jpeg_render_recovery(Some(&plain), &config, &failed)
        .await
        .expect("the recovery route does not fail")
        .expect("the default settings recover the tall scan")
        .0;
    assert_eq!(text.split_whitespace().count(), 440);
}

#[tokio::test]
#[serial_test::serial]
async fn the_gray_jpeg_render_recovery_reads_a_user_password_pdf_only_with_the_configured_password() {
    crate::plugins::ensure_ocr_backends_initialized(crate::plugins::set::default_plugin_set());
    let failed = budget_refused_run();
    let plain = bytes::Bytes::from_static(TALL_JPEG);
    let plain_text = try_gray_jpeg_render_recovery(Some(&plain), &config(None), &failed)
        .await
        .expect("the recovery route does not fail")
        .expect("the plain tall scan recovers")
        .0;
    assert!(!plain_text.trim().is_empty(), "the control reads text");

    let locked = encrypted(TALL_JPEG);
    assert!(
        try_gray_jpeg_render_recovery(Some(&locked), &config(Some(vec!["secret".to_string()])), &failed)
            .await
            .expect("the recovery route does not fail")
            .is_none(),
        "the route's PDF-option policy rejects configured passwords, so an encrypted file recovers nothing"
    );
    assert!(
        try_gray_jpeg_render_recovery(Some(&locked), &config(None), &failed)
            .await
            .expect("the recovery route does not fail")
            .is_none(),
        "without the password the reopen fails"
    );

    let two_page = bytes::Bytes::from(two_page_tall_jpeg());
    let mut token = crate::cancellation::CancellationToken::new();
    token.pdf_page_limit = Some(1);
    let limited = ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime::with_token(token),
        ..config(None)
    };
    let limited_text = try_gray_jpeg_render_recovery(Some(&two_page), &limited, &failed)
        .await
        .expect("the recovery route does not fail")
        .expect("the configured page limit reopens the two-page scan as one page")
        .0;
    assert_eq!(limited_text, plain_text, "the first page reads the same text");
    assert!(
        try_gray_jpeg_render_recovery(Some(&two_page), &config(None), &failed)
            .await
            .expect("the recovery route does not fail")
            .is_none(),
        "without the page limit the two-page document is not accepted as the one-page reopen"
    );
}
