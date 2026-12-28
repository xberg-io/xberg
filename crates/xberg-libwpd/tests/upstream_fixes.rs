//! Behaviour that depends on libwpd fixes made after the 0.10.3 release. The
//! inputs are built here, so no corpus is needed.

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use xberg_libwpd::WpdEvent;

/// Character set number of the WordPerfect Greek set.
const GREEK: u8 = 8;

/// A WP 5.x document: the 16-byte header followed by `body`.
fn wp5_document(body: &[u8]) -> Vec<u8> {
    let mut doc = vec![0xff, b'W', b'P', b'C'];
    doc.extend_from_slice(&16u32.to_le_bytes());
    doc.extend_from_slice(&[0x01, 0x0a, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]);
    doc.extend_from_slice(body);
    doc
}

/// The WP5 extended-character function: `0xc0 <index> <set> 0xc0`.
fn greek(index: u8) -> [u8; 4] {
    [0xc0, index, GREEK, 0xc0]
}

#[test]
fn should_map_wp5_greek_capital_and_final_sigma_and_rho_symbol() {
    let body = [greek(38), greek(39), greek(65)].concat();

    let document = xberg_libwpd::extract_document(&wp5_document(&body)).expect("WP5 document");

    let text: String = document
        .events
        .iter()
        .filter_map(|event| match event {
            WpdEvent::Text(text) => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(text, "\u{3a3}\u{3c2}\u{3f1}");
}

#[test]
fn should_not_detect_utf8_html_as_wordperfect() {
    let html = "<!DOCTYPE html>\n<html><body><p>\u{e9}\u{e9}\u{e9}\u{e9}</p></body></html>\n";

    assert!(!xberg_libwpd::is_supported(html.as_bytes()));
}
