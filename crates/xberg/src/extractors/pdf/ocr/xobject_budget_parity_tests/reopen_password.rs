use super::super::{extract_pages_with_per_page_pipeline, recover_pipeline_document_from_image_xobjects};
use super::support::{BACKEND, Reply, TEXT, config, observer};
use crate::core::config::PdfConfig;

/// `source` encrypted with the user password `secret` (RC4-128).
fn encrypted(source: &[u8]) -> bytes::Bytes {
    let mut document = lopdf::Document::load_mem(source).unwrap();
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

/// A blank page encrypted with the user password `secret`.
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
async fn the_per_page_pipeline_reads_a_user_password_pdf_only_with_the_configured_password() {
    let pdf = password_pdf();
    let mut reads = Vec::new();
    for passwords in [Some(vec!["secret".to_string()]), None] {
        let (plugins, calls) = observer(Reply::Text);
        let (config, _) = config(80 * 1024 * 1024, 80 * 1024 * 1024);
        let mut config = config.with_plugin_set(plugins);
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

/// An inline-image page encrypted with the user password `secret`, whose image bytes come from
/// the decrypted page content rather than a stored XObject stream.
fn inline_image_pdf() -> Vec<u8> {
    use lopdf::{Document, Object, Stream, dictionary};
    let mut document = Document::with_version("1.7");
    let pages = document.new_object_id();
    let content = document.add_object(Stream::new(
        dictionary! {},
        b"q 32 0 0 24 0 0 cm BI /W 2 /H 2 /CS /RGB /BPC 8 /F /AHx ID FF000000FF000000FF0000FF> EI Q".to_vec(),
    ));
    let page = document.add_object(dictionary! {
        "Type" => "Page",
        "Parent" => pages,
        "MediaBox" => vec![0.into(), 0.into(), 32.into(), 24.into()],
        "Contents" => content,
    });
    document.objects.insert(
        pages,
        Object::Dictionary(dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page.into()],
            "Count" => 1,
        }),
    );
    let catalog = document.add_object(dictionary! {"Type" => "Catalog", "Pages" => pages});
    document.trailer.set("Root", catalog);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).unwrap();
    bytes
}

/// The document image-XObject recovery reopens the source to read its embedded images.
#[tokio::test]
async fn the_document_image_xobject_recovery_reads_a_user_password_pdf_only_with_the_configured_password() {
    let source = inline_image_pdf();
    let plain = bytes::Bytes::from(source.clone());
    let locked = encrypted(&source);
    let mut reads = Vec::new();
    for (pdf, passwords) in [
        (plain, None),
        (locked.clone(), Some(vec!["secret".to_string()])),
        (locked, None),
    ] {
        let (plugins, calls) = observer(Reply::Text);
        let (config, ocr) = config(80 * 1024 * 1024, 80 * 1024 * 1024);
        let mut config = config.with_plugin_set(plugins);
        config.pdf_options = Some(PdfConfig {
            passwords,
            ..PdfConfig::default()
        });
        let run = recover_pipeline_document_from_image_xobjects(Some(&pdf), &config, &ocr, BACKEND)
            .await
            .expect("the recovery route does not fail");
        reads.push((run.map(|outcome| outcome.text), calls.lock().unwrap().len()));
    }
    assert_eq!(
        reads,
        [(Some(TEXT.to_string()), 1), (Some(TEXT.to_string()), 1), (None, 0)]
    );
}
