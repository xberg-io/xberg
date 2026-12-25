//! Detection of the header-less WP 4.2 and WP 1.x formats. The inputs are built here, so no
//! corpus is needed.

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use xberg_libwpd::WpdEvent;

fn text_of(data: &[u8]) -> String {
    assert!(xberg_libwpd::is_supported(data), "not detected: {data:?}");
    let document = xberg_libwpd::extract_document(data).expect("header-less document");
    document
        .events
        .iter()
        .filter_map(|event| match event {
            WpdEvent::Text(text) => Some(text.as_str()),
            WpdEvent::Space => Some(" "),
            _ => None,
        })
        .collect()
}

#[test]
fn should_detect_a_document_with_only_single_byte_function_codes() {
    assert_eq!(text_of(b"Hello\x90 World\x91"), "Hello World");
}

#[test]
fn should_detect_a_multi_byte_function_code_in_the_last_three_bytes() {
    assert_eq!(text_of(b"Hello\xcd\x41\xcd"), "Hello");
}
