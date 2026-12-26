//! Every reopen of the source bytes must authenticate with `pdf_options.passwords` and honor the
//! page limit; an unauthenticated reopen read a user-password PDF as pages with no text (#3807).

use super::rendering::{
    fallback_render_document, open_pdf_for_full_ocr_limited, open_pdf_for_page_ocr_limited, pre_rendered_page_geometry,
};
use crate::core::config::{ExtractionConfig, PdfConfig};
use crate::extractors::pdf::pdf_reopen;

/// Three pages, user password "secret" (generated with qpdf from `encrypted_needs_password.pdf`).
const THREE_PAGES: &[u8] = include_bytes!("../../../../tests/fixtures/pdf/encrypted_three_pages.pdf");

fn content() -> bytes::Bytes {
    bytes::Bytes::from_static(THREE_PAGES)
}

fn config(passwords: Option<&str>, page_limit: Option<usize>) -> ExtractionConfig {
    let mut config = ExtractionConfig {
        pdf_options: Some(PdfConfig {
            passwords: passwords.map(|password| vec![password.to_string()]),
            ..PdfConfig::default()
        }),
        ..ExtractionConfig::default()
    };
    if let Some(limit) = page_limit {
        let mut token = crate::cancellation::CancellationToken::new();
        token.pdf_page_limit = Some(limit);
        config.runtime.cancel_token = Some(token);
    }
    config
}

#[test]
fn the_reopen_spec_carries_the_configured_passwords_and_page_limit() {
    let reopen = pdf_reopen(&config(Some("secret"), Some(2)));
    assert_eq!(reopen.passwords, vec!["secret".to_string()]);
    assert_eq!(reopen.page_limit, Some(2));
}

#[test]
fn page_ocr_reopen_authenticates_and_applies_the_page_limit() {
    let (_, pages, rotations) =
        open_pdf_for_page_ocr_limited(&content(), &pdf_reopen(&config(Some("secret"), Some(2)))).unwrap();
    assert_eq!((pages, rotations.len()), (2, 2));
    assert!(open_pdf_for_page_ocr_limited(&content(), &pdf_reopen(&config(None, Some(2)))).is_err());
}

#[test]
fn full_ocr_reopen_authenticates_and_applies_the_page_limit() {
    let (_, pages, _) =
        open_pdf_for_full_ocr_limited(&content(), &pdf_reopen(&config(Some("secret"), Some(2)))).unwrap();
    assert_eq!(pages, 2);
    assert!(open_pdf_for_full_ocr_limited(&content(), &pdf_reopen(&config(None, None))).is_err());
}

#[test]
fn page_geometry_reopen_reads_the_pages_of_an_authenticated_document() {
    let content = content();
    let geometry = pre_rendered_page_geometry(&content, 3, &pdf_reopen(&config(Some("secret"), None)));
    assert_eq!(geometry.dimensions_pt, vec![(612.0, 792.0); 3]);
    let unreadable = pre_rendered_page_geometry(&content, 3, &pdf_reopen(&config(None, None)));
    assert!(unreadable.dimensions_pt.is_empty());
}

#[test]
fn the_xobject_fallback_reads_the_shared_document() {
    let content = content();
    let mut reopen = pdf_reopen(&config(Some("secret"), None));
    let shared = reopen.open_shared(&content).unwrap();
    reopen.shared = Some(std::sync::Arc::clone(&shared));
    let mut memo = None;
    let document = fallback_render_document(&mut memo, Some(&content), &reopen).unwrap();
    assert!(std::ptr::eq(document, std::sync::Arc::as_ptr(&shared)));
    assert!(memo.is_none());
}

#[test]
fn the_xobject_fallback_reopen_authenticates() {
    let content = content();
    let mut memo = None;
    assert!(fallback_render_document(&mut memo, Some(&content), &pdf_reopen(&config(Some("secret"), None))).is_some());
    let mut memo = None;
    assert!(fallback_render_document(&mut memo, Some(&content), &pdf_reopen(&config(None, None))).is_none());
}
