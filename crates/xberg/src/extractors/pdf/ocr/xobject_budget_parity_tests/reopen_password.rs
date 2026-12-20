use super::super::extract_pages_with_per_page_pipeline;
use super::support::{Reply, config, observer};
use crate::core::config::PdfConfig;

/// A blank page encrypted with the user password `secret` (RC4-128).
fn password_pdf() -> bytes::Bytes {
    let mut document =
        lopdf::Document::load_mem(&crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0)).unwrap();
    let id = lopdf::Object::String(vec![7; 16], lopdf::StringFormat::Hexadecimal);
    document.trailer.set("ID", vec![id.clone(), id]);
    let state = lopdf::EncryptionState::try_from(lopdf::EncryptionVersion::V2 {
        document: &document,
        owner_password: "owner",
        user_password: "secret",
        key_length: 128,
        permissions: lopdf::Permissions::PRINTABLE,
    })
    .unwrap();
    document.encrypt(&state).unwrap();
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes::Bytes::from(bytes)
}

/// The per-page route opens the source itself to count the pages it reads.
#[tokio::test]
#[serial_test::serial]
async fn the_per_page_pipeline_reads_a_user_password_pdf_only_with_the_configured_password() {
    let pdf = password_pdf();
    let mut reads = Vec::new();
    for passwords in [Some(vec!["secret".to_string()]), None] {
        let (_guard, calls) = observer(Reply::Text);
        let (mut config, _) = config(80 * 1024 * 1024, 80 * 1024 * 1024);
        config.pdf_options = Some(PdfConfig {
            passwords,
            ..PdfConfig::default()
        });
        let run = extract_pages_with_per_page_pipeline(
            &pdf,
            &config,
            None,
            None,
            #[cfg(feature = "layout-detection")]
            None,
        )
        .await;
        reads.push((run.is_ok(), calls.lock().unwrap().len()));
    }
    assert_eq!(reads, [(true, 1), (false, 0)]);
}
