//! The `TJ` array scans behind the carried `Tc` pull find the lead offset and stay linear (#3967).

use super::super::adaptive_spacing::{TJ_SCAN_STEPS, lead_offset_index};
use super::super::*;
use super::extraction_and_rotation::create_test_font;

fn text(bytes: &[u8]) -> TextElement {
    TextElement::String(bytes.to_vec())
}

#[test]
fn lead_offset_follows_leading_zeros_and_empty_strings() {
    let array = [
        TextElement::Offset(0.0),
        text(b""),
        TextElement::Offset(0.0),
        TextElement::Offset(-5.0),
        text(b"x"),
    ];

    assert_eq!(lead_offset_index(&array), Some(3));
}

#[test]
fn array_that_draws_first_has_no_lead_offset() {
    let array = [TextElement::Offset(0.0), text(b"x"), TextElement::Offset(-5.0)];

    assert_eq!(lead_offset_index(&array), None);
}

#[test]
fn array_of_zero_offsets_has_no_lead_offset() {
    let array = [TextElement::Offset(0.0), text(b""), TextElement::Offset(0.0)];

    assert_eq!(lead_offset_index(&array), None);
}

/// 100,000 zero offsets and 100,000 kerns after a tracked array, so the kerns are judged with a lead
/// pull: the scans visit a few elements per array element, where a rescan of the zeros for every kern
/// would visit 10^10.
#[test]
fn judging_a_long_array_after_a_carried_pull_visits_each_element_a_few_times() {
    const RUN: usize = 100_000;
    let mut font = create_test_font();
    font.widths = Some((32..=126).map(|code| if code == 32 { 250.0 } else { 500.0 }).collect());
    font.first_char = Some(32);
    font.last_char = Some(126);
    let mut extractor = TextExtractor::with_config(TextExtractionConfig::default());
    extractor.add_font("F1".to_string(), font);
    extractor.extract_spans = true;
    let stream = format!(
        "BT /F1 8.5 Tf -1 Tc 20 170 Td [(p) -72 (r) -78 (o) -90 (b)] TJ [{}{}(x)] TJ ET",
        "0 ".repeat(RUN),
        "-5 ".repeat(RUN)
    );
    TJ_SCAN_STEPS.with(|steps| steps.set(0));

    extractor.run_content_stream(stream.as_bytes()).unwrap();

    let steps = TJ_SCAN_STEPS.with(std::cell::Cell::get);
    assert!(steps >= 2 * RUN, "{steps} steps: the scans were not reached");
    assert!(steps <= 8 * RUN, "{steps} steps for {} elements", 2 * RUN + 1);
}
