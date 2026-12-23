mod common;

use common::build_and_extract_page0;

const LONG: usize = 40_000;

#[test]
fn a_tj_string_past_32767_bytes_is_read_whole() {
    let content = format!("BT /F1 1 Tf 10 100 Td ({}) Tj ET", "a".repeat(LONG));
    let text = build_and_extract_page0(&content);
    assert_eq!(text.matches('a').count(), LONG);
}

#[test]
fn a_tj_array_string_past_32767_bytes_is_read_whole() {
    let content = format!("BT /F1 1 Tf 10 100 Td [({}) -10 (z)] TJ ET", "a".repeat(LONG));
    let text = build_and_extract_page0(&content);
    assert_eq!(text.matches('a').count(), LONG);
}
