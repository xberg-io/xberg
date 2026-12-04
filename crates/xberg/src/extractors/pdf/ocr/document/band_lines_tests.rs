//! The native band lines of a margin-only page that goes to OCR: they go first without a check that the
//! OCR text confirms them, and an OCR row that reads one of them again leaves the OCR text.

use super::{PlainOcrRows, band_layers, band_lines_to_put_first, layer_lines_absent_from_ocr, text_with_layer_first};

const HEADER: &str = "Quarterly Review 2025";
const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";

fn page_text(layer: &str, read: &str) -> String {
    let first = band_lines_to_put_first(layer, read, PlainOcrRows::every());
    first.map_or_else(|| read.to_string(), |first| text_with_layer_first(read, &first))
}

#[test]
fn a_band_line_the_ocr_text_lacks_goes_first_without_a_confirming_read() {
    let text = page_text(HEADER, BODY);
    assert!(text.starts_with(HEADER), "{text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

#[test]
fn a_band_line_the_ocr_text_holds_is_not_put_first_again() {
    let read = format!("{HEADER}\n{BODY}");
    assert!(band_lines_to_put_first(HEADER, &read, PlainOcrRows::every()).is_none());
}

/// Pairs of a native row and an OCR row that read the same words but differ as lines.
const TWINS: [(&str, &str); 6] = [
    ("**Quarterly Review 2025**", "Quarterly Review 2025"),
    ("* Quarterly Review 2025 *", "Quarterly Review 2025"),
    ("Quarterly Review 2025 **", "Quarterly Review 2025"),
    ("Quarterly Review 2025", "Quarterly Review, 2025."),
    ("Quarterly Review 2025", "QUARTERLY REVIEW 2025 |||"),
    ("Quarterly Review 2025", "- Quarterly - Review - 2025 -"),
];

#[test]
fn an_ocr_row_with_the_same_words_as_a_band_line_leaves_the_ocr_text() {
    let mut decided_by_the_words = 0;
    for (layer, twin) in TWINS {
        let read = format!("{twin}\n{BODY}");
        let Some(restore) = layer_lines_absent_from_ocr(layer, &read) else {
            continue;
        };
        let text = page_text(layer, &read);
        assert_eq!(
            text.to_lowercase().matches("quarterly").count(),
            1,
            "{layer:?} {twin:?}: {text:?}"
        );
        assert!(text.contains("committee met"), "{text:?}");
        if restore.misread.is_empty() {
            decided_by_the_words += 1;
        }
    }
    assert!(decided_by_the_words > 0, "no pair is left to the words rule alone");
}

#[test]
fn an_ocr_row_with_other_words_than_a_band_line_stays() {
    let (layer, other) = ("Quarterly Review 2025", "- Quarterly - Review - 2026 -");
    let read = format!("{other}\n{BODY}");
    let text = page_text(layer, &read);
    assert_eq!(text.to_lowercase().matches("quarterly").count(), 2, "{text:?}");
}

#[test]
fn each_band_line_takes_one_ocr_row_and_a_row_is_taken_once() {
    let layer = "Page 7\nPage 7";
    let read = format!("Page: 7\n{BODY}");
    let text = page_text(layer, &read);
    assert_eq!(text.matches("Page").count(), 2, "{text:?}");
    assert!(!text.contains("Page: 7"), "the OCR twin left once: {text:?}");
}

#[test]
fn the_band_layer_of_a_page_is_its_trimmed_text_and_a_blank_page_has_none() {
    let text = "  Header one \n\n   \nHeader three";
    let boundary = |page_number, byte_start, byte_end| crate::types::PageBoundary {
        byte_start,
        byte_end,
        page_number,
    };
    let boundaries = [boundary(1, 0, 14), boundary(2, 14, 19), boundary(3, 19, text.len())];
    let layers = band_layers(text, &boundaries, &[1, 2]);
    assert_eq!(layers.get(&1).map(String::as_str), Some("Header one"));
    assert!(!layers.contains_key(&2), "a blank page has no layer");
    assert!(!layers.contains_key(&3), "a page that is not listed has no layer");
}

#[test]
fn two_band_lines_that_differ_as_lines_take_two_ocr_rows_and_not_one() {
    let layer = "Page 7\n**Page 7**";
    let read = format!("Page: 7\nPage: 7\n{BODY}");
    let text = page_text(layer, &read);
    assert_eq!(text.matches("Page").count(), 2, "{text:?}");
    assert!(!text.contains("Page: 7"), "both OCR twins left: {text:?}");
}

#[test]
fn a_band_line_with_no_words_does_not_take_an_ocr_row_with_no_words() {
    let read = format!("***\n{BODY}");
    let text = page_text("---\nQuarterly Review 2025", &read);
    assert!(text.contains("***"), "the OCR rule line stays: {text:?}");
    assert!(text.contains("Quarterly Review 2025"), "{text:?}");
}
