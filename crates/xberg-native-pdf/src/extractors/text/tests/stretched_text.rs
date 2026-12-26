//! Text drawn wider than high keeps its words: the split at cell gaps widens its limit with the glyphs (#5158).

use super::super::*;
use super::extraction_and_rotation::create_test_font;

fn texts(stream: &str) -> Vec<String> {
    let mut font = create_test_font();
    font.base_font = "Helvetica".to_string();
    font.widths = Some(vec![600.0; 95]);
    font.first_char = Some(32);
    font.last_char = Some(126);
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    spans.into_iter().map(|span| span.text).collect()
}

#[test]
fn a_word_stays_whole_however_the_stream_stretches_it() {
    for (how, stream) in [
        ("Tz", "BT /F1 10 Tf 400 Tz 1 0 0 1 40 700 Tm (4821) Tj ET"),
        (
            "Tz with TJ",
            "BT /F1 10 Tf 400 Tz 1 0 0 1 40 700 Tm [(48) -10 (21)] TJ ET",
        ),
        ("text matrix", "BT /F1 10 Tf 4 0 0 1 40 700 Tm (4821) Tj ET"),
        (
            "page matrix",
            "4 0 0 1 0 0 cm BT /F1 10 Tf 1 0 0 1 10 700 Tm (4821) Tj ET",
        ),
        ("invisible", "BT /F1 10 Tf 3 Tr 400 Tz 1 0 0 1 40 700 Tm (4821) Tj ET"),
    ] {
        assert_eq!(texts(stream), ["4821"], "{how}");
    }
}

/// The glyphs are as wide as before, but tracking puts more than two font sizes between their origins.
#[test]
fn tracked_cells_of_plain_text_still_split() {
    assert_eq!(
        texts("BT /F1 10 Tf 30 Tc 1 0 0 1 40 700 Tm (482) Tj ET"),
        ["4", "8", "2"]
    );
}
