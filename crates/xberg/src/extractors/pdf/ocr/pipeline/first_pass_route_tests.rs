use super::accepted_single_page_first_pass;
use crate::core::config::{ExtractionConfig, OcrConfig, PdfConfig};
use crate::extractors::security::SecurityLimits;
use crate::ocr::tesseract_backend::read_counter;

const ORDINARY_SCAN: &[u8] =
    include_bytes!("../../../../../tests/fixtures/ocr/detached_heading_frame_2497/heading-table-0.pdf");

fn config(key: usize) -> ExtractionConfig {
    let limits = SecurityLimits {
        max_archive_size: key,
        ..Default::default()
    };
    ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            security_limits: Some(limits.clone()),
            ..Default::default()
        }),
        security_limits: Some(limits),
        ..Default::default()
    }
}

#[tokio::test]
async fn an_unbounded_one_page_scan_is_read_exactly_once() {
    let key = 512 * 1024 * 1024 + 1;
    let mut config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ..config(key)
    };
    // The caller's own preprocessing keeps the page from its second, unbinarized read. ~keep
    config
        .ocr
        .as_mut()
        .unwrap()
        .tesseract_config
        .get_or_insert_default()
        .preprocessing = Some(Default::default());
    let input = crate::ExtractInput::from_bytes(ORDINARY_SCAN.to_vec(), "application/pdf", None);
    let output = crate::extract(input, &config).await.expect("extract the ordinary scan");
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    assert_eq!(read_counter::reads(key), 1);
}

#[tokio::test]
async fn an_unbounded_one_page_scan_is_not_offered_the_first_pass() {
    let key = 512 * 1024 * 1024 + 2;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let first = accepted_single_page_first_pass(
        &bytes::Bytes::from_static(ORDINARY_SCAN),
        &config(key),
        None,
        None,
        &thresholds,
    )
    .await;
    assert!(first.is_none());
    assert_eq!(read_counter::reads(key), 0);
}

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

fn bounded_config(key: usize, passwords: Option<Vec<String>>) -> ExtractionConfig {
    let limits = SecurityLimits {
        max_archive_size: key,
        max_content_size: 16 * 1024 * 1024,
        ..Default::default()
    };
    ExtractionConfig {
        use_cache: false,
        pdf_options: Some(PdfConfig {
            passwords,
            ..Default::default()
        }),
        ocr: Some(OcrConfig {
            security_limits: Some(limits.clone()),
            ..Default::default()
        }),
        security_limits: Some(limits),
        ..Default::default()
    }
}

#[tokio::test]
#[serial_test::serial]
async fn the_single_page_first_pass_reads_a_user_password_pdf_only_with_the_configured_password() {
    let key = 512 * 1024 * 1024 + 3;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let plain = accepted_single_page_first_pass(
        &bytes::Bytes::from_static(ORDINARY_SCAN),
        &bounded_config(key, None),
        None,
        None,
        &thresholds,
    )
    .await
    .expect("the bounded plain scan is accepted by the first pass");
    assert!(!plain.0.0.trim().is_empty(), "the control reads text");
    let locked = encrypted(ORDINARY_SCAN);
    let with_password = accepted_single_page_first_pass(
        &locked,
        &bounded_config(key, Some(vec!["secret".to_string()])),
        None,
        None,
        &thresholds,
    )
    .await
    .expect("the configured password opens the bounded scan");
    assert_eq!(
        with_password.0.0, plain.0.0,
        "the configured password reads the same text as the unprotected file"
    );
    let without = accepted_single_page_first_pass(&locked, &bounded_config(key, None), None, None, &thresholds).await;
    assert!(without.is_none(), "without the password the reopen fails");
}
