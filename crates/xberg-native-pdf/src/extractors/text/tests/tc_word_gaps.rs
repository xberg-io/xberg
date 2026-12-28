//! A raised `Tc` gap between simple-font glyphs is a word boundary (#4004).

use super::super::*;
use super::extraction_and_rotation::create_test_font;

const PAIRS: [(&str, &str); 6] = [
    ("barnel", "cottum"),
    ("lodrin", "pavent"),
    ("mistol", "ruvane"),
    ("tindal", "okrefa"),
    ("gelmor", "hunsip"),
    ("zabrey", "vokint"),
];

/// The spans of `stream` read as the words of `text` in both modes.
fn assert_text(stream: &str, text: &str) {
    for mode in [WordBoundaryMode::Tiebreaker, WordBoundaryMode::Primary] {
        let mut font = create_test_font();
        font.widths = Some(vec![500.0; 95]);
        font.first_char = Some(32);
        font.last_char = Some(126);
        let mut extractor = TextExtractor::with_config(TextExtractionConfig {
            word_boundary_mode: mode,
            ..Default::default()
        });
        extractor.add_font("F1".to_string(), font);
        let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
        let words: Vec<&str> = spans.iter().flat_map(|span| span.text.split_whitespace()).collect();
        assert_eq!(words.join(" "), text, "{mode:?}: {stream}");
    }
}

/// The content stream of the issue generator at `gap_em`.
fn generator_stream(gap_em: f32) -> String {
    let mut ops = vec!["BT".to_string(), "/F1 10 Tf".to_string()];
    for (index, &(first, second)) in PAIRS.iter().enumerate() {
        let y = 740 - 40 * index;
        ops.push(format!(
            "1 0 0 1 72 {y} Tm 0 Tc ({}) Tj {:.2} Tc ({}) Tj 0 Tc ({second}) Tj",
            &first[..first.len() - 1],
            gap_em * 10.0,
            &first[first.len() - 1..],
        ));
    }
    ops.push("ET".into());
    ops.join("\n")
}

fn expected_words(separator: &str) -> String {
    PAIRS
        .iter()
        .map(|(first, second)| format!("{first}{separator}{second}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
fn should_split_each_issue_pair_at_a_tc_word_gap() {
    for gap in [0.25, 0.35, 0.5, 1.0] {
        assert_text(&generator_stream(gap), &expected_words(" "));
    }
}

#[test]
fn should_keep_pairs_fused_below_a_quarter_em_of_tc() {
    for gap in [0.05, 0.15, 0.2] {
        assert_text(&generator_stream(gap), &expected_words(""));
    }
}

#[test]
fn should_split_a_tc_gap_inside_a_two_letter_show() {
    let stream = "BT /F1 10 Tf 72 700 Td 0 Tc (barne) Tj 3.50 Tc (lc) Tj 0 Tc (ottum) Tj ET";
    assert_text(stream, "barnel c ottum");
    let below = "BT /F1 10 Tf 72 700 Td 0 Tc (barne) Tj 1.50 Tc (lc) Tj 0 Tc (ottum) Tj ET";
    assert_text(below, "barnelcottum");
    let fused = "BT /F1 10 Tf 72 700 Td 0 Tc (barne) Tj 0.50 Tc (lc) Tj 0 Tc (ottum) Tj ET";
    assert_text(fused, "barnelcottum");
}

#[test]
fn should_split_a_tc_word_gap_under_scaled_text_matrices() {
    for stream in [
        "BT /F1 10 Tf 0 Tc (barne) Tj 3.50 Tc (l) Tj 0 Tc (cottum) Tj ET",
        "BT /F1 1 Tf 10 0 0 10 72 700 Tm 0 Tc (barne) Tj 0.35 Tc (l) Tj 0 Tc (cottum) Tj ET",
        "BT /F1 1 Tf 10 0 0 5 72 700 Tm 0 Tc (barne) Tj 0.35 Tc (l) Tj 0 Tc (cottum) Tj ET",
        "BT /F1 1 Tf 5 0 0 10 72 700 Tm 0 Tc (barne) Tj 0.35 Tc (l) Tj 0 Tc (cottum) Tj ET",
    ] {
        assert_text(stream, "barnel cottum");
    }
    for stream in [
        "BT /F1 10 Tf 0 Tc (barne) Tj 3.50 Tc (lc) Tj 0 Tc (ottum) Tj ET",
        "BT /F1 1 Tf 10 0 0 10 72 700 Tm 0 Tc (barne) Tj 0.35 Tc (lc) Tj 0 Tc (ottum) Tj ET",
        "BT /F1 1 Tf 10 0 0 5 72 700 Tm 0 Tc (barne) Tj 0.35 Tc (lc) Tj 0 Tc (ottum) Tj ET",
    ] {
        assert_text(stream, "barnel c ottum");
    }
}

#[test]
fn should_keep_uniform_letter_spacing_whole_in_a_tj_show() {
    assert_text("BT /F1 10 Tf 3 Tc 72 700 Td (Chapter) Tj ET", "Chapter");
    assert_text(
        "BT /F1 10 Tf 72 700 Td 0 Tc (abcdef) Tj 10 Tc (spaced) Tj 0 Tc ET",
        "abcdefspaced",
    );
}

#[test]
fn tracked_header_digits_stay_separate_columns() {
    for (digits, expected) in [("78", "7 8 9"), ("678", "6 7 8 9")] {
        let stream = format!("BT /F1 1 Tf 8 0 0 8 60 700 Tm 4.544 Tc ({digits}) Tj 0 Tc (9) Tj ET");
        assert_text(&stream, expected);
    }
}
