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

/// Shows each string at its own `Tm`, `(scale, string, tracking, gap)`: `tracking` is the `Tc` in em and
/// `gap` the room in em between the end of the string's last glyph and the next string (#6194).
fn placed_strings(shows: &[(f32, &str, f32, f32)], open: &str, close: &str) -> String {
    let mut x = 72.0;
    let mut stream = String::new();
    for &(scale, string, tracking, gap) in shows {
        stream.push_str(&format!(
            "{open} {scale:.2} 0 0 10 {x:.2} 700 Tm {tracking:.2} Tc ({string}) Tj {close} "
        ));
        let letters = string.len() as f32;
        x += (0.5 * letters + tracking * (letters - 1.0) + gap) * scale;
    }
    stream
}

/// Reads `shows` in one text object and in a text object for each string.
fn assert_placed(shows: &[(f32, &str, f32, f32)], text: &str) {
    assert_text(&format!("BT /F1 1 Tf {} ET", placed_strings(shows, "", "")), text);
    assert_text(&placed_strings(shows, "BT /F1 1 Tf", "ET"), text);
}

#[test]
fn should_split_a_two_letter_show_that_opens_a_run() {
    assert_placed(
        &[(8.2, "rive", 0.0, 0.0), (9.0, "rb", 0.36, 0.0), (7.6, "ank", 0.0, 0.0)],
        "river bank",
    );
}

#[test]
fn should_not_split_after_a_two_letter_show_whose_last_spacing_a_tm_takes_back() {
    let shows = [
        (10.0, "rive", 0.0, 0.0),
        (10.0, "rb", 0.36, 0.0),
        (10.0, "ank", 0.0, 0.0),
    ];
    assert_placed(&shows, "river bank");
}

#[test]
fn should_split_after_a_two_letter_show_when_the_next_string_starts_past_its_spacing() {
    let shows = [
        (10.0, "rive", 0.0, 0.0),
        (10.0, "ra", 0.36, 0.36),
        (10.0, "bank", 0.0, 0.0),
    ];
    let stream = format!("BT /F1 1 Tf {} ET", placed_strings(&shows, "", ""));
    assert_text(&stream, "river a bank");
}

#[test]
fn should_split_two_letter_shows_that_follow_each_other() {
    for scales in [[10.0; 4], [8.2, 9.0, 7.6, 8.7]] {
        let shows = [
            (scales[0], "g", 0.0, 0.0),
            (scales[1], "ot", 0.36, 0.0),
            (scales[2], "oi", 0.36, 0.0),
            (scales[3], "t", 0.0, 0.0),
        ];
        assert_placed(&shows, "go to it");
    }
}

/// Letter spacing that runs on from string to string is no word gap, whatever the matrices are.
#[test]
fn should_keep_a_letter_spaced_word_of_two_letter_shows_whole() {
    for scales in [[10.0; 3], [8.2, 9.0, 7.6]] {
        let shows = [
            (scales[0], "ga", 0.3, 0.3),
            (scales[1], "rd", 0.3, 0.3),
            (scales[2], "en", 0.3, 0.3),
        ];
        assert_placed(&shows, "garden");
    }
}

/// A spaced two-letter word a word gap after other text does not continue that text's word.
#[test]
fn should_keep_a_letter_spaced_two_letter_word_whole_after_a_word_gap() {
    assert_placed(
        &[(8.2, "made", 0.0, 0.6), (9.0, "of", 0.3, 0.9), (7.6, "wood", 0.0, 0.0)],
        "made of wood",
    );
}

/// The glyph before a `Tm` that takes its spacing back keeps its own width, so the letters after it keep
/// their places.
#[test]
fn should_keep_the_letters_at_their_places_after_a_spacing_is_taken_back() {
    let mut font = create_test_font();
    font.widths = Some(vec![500.0; 95]);
    font.first_char = Some(32);
    font.last_char = Some(126);
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    let shows = [
        (10.0, "rive", 0.0, 0.0),
        (10.0, "rb", 0.36, 0.0),
        (10.0, "ank", 0.0, 0.0),
    ];
    let stream = format!("BT /F1 1 Tf {} ET", placed_strings(&shows, "", ""));
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    let [span] = spans.as_slice() else {
        panic!("expected one span: {spans:?}");
    };
    assert_eq!(span.text, "river bank");
    let expected = [5.0, 5.0, 5.0, 5.0, 5.0, 3.6, 5.0, 5.0, 5.0, 5.0];
    assert_eq!(span.char_widths.len(), expected.len());
    for (width, expected) in span.char_widths.iter().zip(expected) {
        assert!((width - expected).abs() < 0.01, "{:?}", span.char_widths);
    }
    assert!((span.bbox.width - 48.6).abs() < 0.05, "{:?}", span.bbox);
}

/// A spacing that a `Tm` takes back can let the run go on under another horizontal scale. The glyphs
/// before that `Tm` keep the widths they were drawn with.
#[test]
fn should_keep_the_glyph_widths_of_a_run_that_goes_on_under_another_scale() {
    let mut font = create_test_font();
    font.widths = Some(vec![500.0; 95]);
    font.first_char = Some(32);
    font.last_char = Some(126);
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    let shows = [
        (10.0, "rive", 0.0, 0.0),
        (10.0, "rb", 0.36, 0.0),
        (7.6, "ank", 0.0, 0.0),
    ];
    let stream = format!("BT /F1 1 Tf {} ET", placed_strings(&shows, "", ""));
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    let [span] = spans.as_slice() else {
        panic!("expected one span: {spans:?}");
    };
    assert_eq!(span.text, "river bank");
    let expected = [5.0, 5.0, 5.0, 5.0, 5.0, 0.0, 5.0, 3.8, 3.8, 3.8];
    let places = [5.0, 5.0, 5.0, 5.0, 5.0, 3.6, 5.0, 3.8, 3.8, 3.8];
    assert_eq!(span.char_widths.len(), places.len());
    for (width, expected) in span.char_widths.iter().zip(places) {
        assert!((width - expected).abs() < 0.01, "{:?}", span.char_widths);
    }
    assert!((span.bbox.width - 45.0).abs() < 0.05, "{:?}", span.bbox);
    let widths = span.glyph_widths().expect("the widths of measured glyphs");
    assert_eq!(widths.len(), expected.len());
    for (width, expected) in widths.iter().zip(expected) {
        assert!((width - expected).abs() < 0.01, "{widths:?}");
    }
}

/// The spans of a run that ends at x = `end`, then `next` shown there under `matrix`, in one text object
/// and in two.
fn spans_at_the_end_of(run: &str, end: f32, matrix: &str, next: &str) -> [Vec<TextSpan>; 2] {
    ["", "ET BT /F1 1 Tf "].map(|seam| {
        let mut font = create_test_font();
        font.widths = Some(vec![500.0; 95]);
        font.first_char = Some(32);
        font.last_char = Some(126);
        let mut extractor = TextExtractor::new();
        extractor.add_font("F1".to_string(), font);
        let stream = format!("BT /F1 1 Tf 10 0 0 10 72 700 Tm {run} {seam}{matrix} {end} 700 Tm {next} ET");
        extractor.extract_text_spans(stream.as_bytes()).unwrap()
    })
}

/// Perpendicular both ways, and reversed.
const OTHER_DIRECTIONS: [&str; 3] = ["0 10 -10 0", "0 -10 10 0", "-10 0 0 -10"];

/// A string that runs another way from the end of a word does not continue it, so its letter spacing is
/// not compared with the spacing of that word.
#[test]
fn should_keep_a_two_letter_word_whole_that_runs_another_way_from_the_end_of_a_word() {
    for matrix in OTHER_DIRECTIONS {
        for spans in spans_at_the_end_of("0 Tc (rive) Tj", 92.0, matrix, "0.36 Tc (of) Tj") {
            let texts: Vec<&str> = spans.iter().map(|span| span.text.trim()).collect();
            let whole = texts.iter().any(|text| text.contains("of"));
            let cut = texts.iter().any(|text| text.contains("o f") || text.contains("f o"));
            assert!(whole && !cut, "{matrix}: {texts:?}");
        }
    }
}

/// Such a string does not show where the word before it ends either, so that word's span keeps its spacing.
#[test]
fn should_keep_the_spacing_of_a_run_when_the_next_string_runs_another_way() {
    for matrix in OTHER_DIRECTIONS {
        for spans in spans_at_the_end_of("0 Tc (rive) Tj 0.36 Tc (rb) Tj", 105.6, matrix, "0 Tc (ank) Tj") {
            let span = spans
                .iter()
                .find(|span| span.text.trim() == "river b")
                .unwrap_or_else(|| panic!("{matrix}: {spans:?}"));
            assert!((span.bbox.width - 37.2).abs() < 0.05, "{matrix}: {:?}", span.bbox);
        }
    }
}

/// A string of no text draws nothing at the end of a word, so it does not show where that word ends.
#[test]
fn should_not_take_a_spacing_back_at_an_empty_string() {
    let run = "0 Tc (rive) Tj 0.36 Tc (rb) Tj ET BT /F1 1 Tf 10 0 0 10 105.6 700 Tm () Tj";
    for spans in spans_at_the_end_of(run, 105.6, "0 10 -10 0", "0 Tc (ank) Tj") {
        let span = spans.iter().find(|span| span.text.trim() == "river b");
        let span = span.unwrap_or_else(|| panic!("{spans:?}"));
        assert!((span.bbox.width - 37.2).abs() < 0.05, "{:?}", span.bbox);
    }
}

/// An empty string before a two-letter one does not hide the word that the two letters go on.
#[test]
fn should_split_a_two_letter_show_after_an_empty_string() {
    assert_text(
        "BT /F1 1 Tf 8 0 0 10 72 700 Tm 0 Tc (rive) Tj 9 0 0 10 88 700 Tm () Tj 0.36 Tc (rb) Tj \
         7 0 0 10 100.24 700 Tm 0 Tc (ank) Tj ET",
        "river bank",
    );
}

/// A matrix with another scale and no string after it does not move the end of the word before it.
#[test]
fn should_keep_the_end_of_a_word_under_a_matrix_that_shows_nothing() {
    for (x, expected) in [(112.0, ["rive", "of"].as_slice()), (92.0, &["riveo", "f"])] {
        let mut font = create_test_font();
        font.widths = Some(vec![500.0; 95]);
        font.first_char = Some(32);
        font.last_char = Some(126);
        let mut extractor = TextExtractor::new();
        extractor.add_font("F1".to_string(), font);
        let stream = format!(
            "BT /F1 1 Tf 10 0 0 10 72 700 Tm 0 Tc (rive) Tj 20 0 0 10 92 700 Tm ET \
             BT /F1 1 Tf 20 0 0 10 {x} 700 Tm 0.36 Tc (of) Tj ET"
        );
        let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
        let texts: Vec<&str> = spans.iter().flat_map(|span| span.text.split_whitespace()).collect();
        assert_eq!(texts, expected, "{x}: {spans:?}");
    }
}

/// A matrix at the end of a glyph with no string after it does not show that its spacing is no gap. The
/// next matrix, or the end of the text object, finds the spacing in place again.
#[test]
fn should_keep_the_spacing_of_a_run_under_a_matrix_that_shows_nothing() {
    for idle in ["7.6 0 0 10 105.6 700 Tm", "10 0 0 10 105.6 700 Tm"] {
        let run = format!("0 Tc (rive) Tj 0.36 Tc (rb) Tj {idle}");
        for spans in spans_at_the_end_of(&run, 105.6, "0 10 -10 0", "0 Tc (ank) Tj") {
            let span = spans.iter().find(|span| span.text.trim() == "river b");
            let span = span.unwrap_or_else(|| panic!("{idle}: {spans:?}"));
            assert!((span.bbox.width - 37.2).abs() < 0.05, "{idle}: {:?}", span.bbox);
            let widths: f32 = span.char_widths.iter().sum();
            assert!((widths - 37.2).abs() < 0.05, "{idle}: {:?}", span.char_widths);
        }
    }
}

/// The spacing is taken back once when two matrices in a row name the end of the glyph.
#[test]
fn should_split_once_when_two_matrices_set_the_same_place() {
    for idle in ["7.6 0 0 10 105.6 700 Tm", "10 0 0 10 105.6 700 Tm"] {
        assert_text(
            &format!(
                "BT /F1 1 Tf 10 0 0 10 72 700 Tm 0 Tc (rive) Tj 0.36 Tc (rb) Tj {idle} \
                 10 0 0 10 105.6 700 Tm 0 Tc (ank) Tj ET"
            ),
            "river bank",
        );
    }
}

/// Text raised by a whole em does not go on the word that ends below it, also when a show of nothing
/// comes before the rise.
#[test]
fn should_keep_a_raised_two_letter_word_whole_over_the_end_of_a_word() {
    for raised in ["10 Ts 1 0 0 1 92 700 Tm", "1 0 0 1 92 700 Tm () Tj 10 Ts"] {
        let mut font = create_test_font();
        font.widths = Some(vec![500.0; 95]);
        font.first_char = Some(32);
        font.last_char = Some(126);
        let mut extractor = TextExtractor::new();
        extractor.add_font("F1".to_string(), font);
        let stream =
            format!("BT /F1 10 Tf 0 Ts 1 0 0 1 72 700 Tm 0 Tc (rive) Tj ET BT /F1 10 Tf {raised} 3.6 Tc (of) Tj ET");
        let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
        let text: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        let text = text.join("|");
        assert!(text.contains("of") && !text.contains("o f"), "{raised}: {text}");
    }
}

/// A `TJ` array at the end of the glyph shows that its spacing is no gap, as a `Tj` does.
#[test]
fn should_take_a_spacing_back_when_an_array_shows_the_next_string() {
    for scale in ["10", "7.6"] {
        assert_text(
            &format!(
                "BT /F1 1 Tf 10 0 0 10 72 700 Tm 0 Tc (rive) Tj 0.36 Tc (rb) Tj \
                 {scale} 0 0 10 105.6 700 Tm 0 Tc [(ank)] TJ ET"
            ),
            "river bank",
        );
    }
}

/// The equation `∆α = δ` of NASA report 20040081236, page 28: one string holds `α` and `δ`, its spacing
/// is the room for the `=`, and the `=` is drawn there next. That room is no word gap. The same strings in
/// a text font hold the end of a word and the start of the next.
#[test]
fn should_keep_the_room_for_a_sign_inside_a_formula_of_a_symbol_font() {
    for (base_font, expected) in [("APAIPN+Symbol", "\u{394}αδΒ"), ("APAIPN+Times-Roman", "Da dB")] {
        let mut font = create_test_font();
        font.base_font = base_font.to_string();
        font.widths = Some(vec![609.0; 95]);
        font.first_char = Some(32);
        font.last_char = Some(126);
        let mut extractor = TextExtractor::new();
        extractor.add_font("F4".to_string(), font);
        let stream = "BT /F4 1 Tf 10 0 0 10 404.9687 239 Tm (D) Tj 10 0 2.2 10 411.0625 239 Tm 1.1065 Tc (ad) Tj \
                      10 0 0 10 420.8437 239 Tm 0 Tc (B) Tj ET";
        let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
        let text: String = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(text, expected, "{base_font}");
    }
}

/// An offset at the start of the array moves the next glyph from the place of the `Tm`. Back at the pen
/// that the spacing left, it shows that the page has the gap, so the run keeps its width. A kern leaves the
/// glyph at the end of the run's last glyph.
#[test]
fn should_keep_a_spacing_that_the_first_offset_of_an_array_moves_over() {
    for (matrix, next, width) in [
        ("10 0 0 10", "[-360 (ank)] TJ", 37.2),
        ("10 0 0 10", "[-180 () -180 (ank)] TJ", 37.2),
        ("10 0 0 10", "[-360] TJ (ank) Tj", 37.2),
        ("10 0 0 10", "[-20 (ank)] TJ", 33.6),
        ("7.6 0 0 10", "[-473.7 (ank)] TJ", 37.2),
        ("7.6 0 0 10", "[20 (ank)] TJ", 33.6),
    ] {
        let run = "0 Tc (rive) Tj 0.36 Tc (rb) Tj";
        let [spans, _] = spans_at_the_end_of(run, 105.6, matrix, &format!("0 Tc {next}"));
        let span = spans.iter().find(|span| span.text.starts_with("river b"));
        let span = span.unwrap_or_else(|| panic!("{matrix} {next}: {spans:?}"));
        let widths: f32 = span.char_widths[..7].iter().sum();
        assert!((widths - width).abs() < 0.05, "{matrix} {next}: {span:?}");
        // `ank` joins the span or is a span of its own; either way the whole line is as wide as it is drawn. ~keep
        let end = spans
            .iter()
            .map(|span| span.bbox.x + span.bbox.width)
            .fold(0.0, f32::max);
        let scale: f32 = matrix.split(' ').next().unwrap().parse().unwrap();
        assert!(
            (end - 72.0 - width - 1.5 * scale).abs() < 0.3,
            "{matrix} {next}: {spans:?}"
        );
    }
}

/// Text that an array draws elsewhere ends the word before it.
#[test]
fn should_keep_a_two_letter_word_whole_after_an_array_drawn_elsewhere() {
    let mut font = create_test_font();
    font.widths = Some(vec![500.0; 95]);
    font.first_char = Some(32);
    font.last_char = Some(126);
    let mut extractor = TextExtractor::new();
    extractor.add_font("F1".to_string(), font);
    let stream = "BT /F1 10 Tf 1 0 0 1 72 700 Tm 0 Tc (rive) Tj ET \
                  BT 1 0 0 1 200 650 Tm [(xyz)] TJ ET \
                  BT 1 0 0 1 92 700 Tm 3.6 Tc (of) Tj ET";
    let spans = extractor.extract_text_spans(stream.as_bytes()).unwrap();
    let text: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    let text = text.join("|");
    assert!(text.contains("of") && !text.contains("o f"), "{text}");
}

/// The letters of one glyph share its spacing, so taking it back and putting it back changes them alike:
/// their widths add up to the width of the run.
#[test]
fn should_take_back_the_spacing_of_a_glyph_that_stands_for_three_letters() {
    let run = "BT /F1 1 Tf 10 0 0 10 72 700 Tm 0 Tc (rive) Tj 0.36 Tc (A) Tj";
    for (next, letters, expected) in [
        ("10 0 0 10 97 700 Tm 0 Tc (ank) Tj ET", "riveffi", 25.0),
        (
            "10 0 0 10 97 700 Tm ET BT /F1 1 Tf 8 0 0 10 97 700 Tm 0 Tc (ank) Tj ET",
            "riveffi",
            25.0,
        ),
        (
            "10 0 0 10 97 700 Tm 0 10 -10 0 97 700 Tm 0 Tc (ank) Tj ET",
            "riveffi",
            28.6,
        ),
    ] {
        let mut font = super::ligature_glyph::simple_font_decoding_a_to("006600660069");
        font.encoding = create_test_font().encoding;
        font.widths = Some(vec![500.0; 95]);
        font.first_char = Some(32);
        font.last_char = Some(126);
        let mut extractor = TextExtractor::new();
        extractor.add_font("F1".to_string(), font);
        let spans = extractor
            .extract_text_spans(format!("{run} {next}").as_bytes())
            .unwrap();
        let span = spans.iter().find(|span| span.text.starts_with(letters));
        let span = span.unwrap_or_else(|| panic!("{next}: {spans:?}"));
        let width: f32 = span.char_widths[..letters.len()].iter().sum();
        assert!((width - expected).abs() < 0.05, "{next}: {span:?}");
        let letter = (expected - 20.0) / 3.0;
        for width in &span.char_widths[4..7] {
            assert!((width - letter).abs() < 0.02, "{next}: {:?}", span.char_widths);
        }
    }
}

/// A raised string does not show where the run below it ends, shown by itself or from an array, and it
/// keeps its own rise.
#[test]
fn should_keep_the_spacing_of_a_run_before_a_raised_string() {
    for (rise, width) in [(1.0, 37.2), (-1.0, 37.2), (0.0, 33.6)] {
        for matrix in ["10 0 0 10", "7.6 0 0 10"] {
            for show in ["(ank) Tj", "() Tj (ank) Tj", "[(ank)] TJ"] {
                let rise_after_tm = format!("{rise} Ts 0 Tc {show}");
                let run = "0 Tc (rive) Tj 0.36 Tc (rb) Tj";
                let [after, _] = spans_at_the_end_of(run, 105.6, matrix, &rise_after_tm);
                let [before, _] =
                    spans_at_the_end_of(&format!("{run} {rise} Ts"), 105.6, matrix, &format!("0 Tc {show}"));
                for spans in [after, before] {
                    let context = format!("{rise} {matrix} {show}: {spans:?}");
                    let span = spans.iter().find(|span| span.text.starts_with("river b"));
                    let span = span.unwrap_or_else(|| panic!("{context}"));
                    let widths: f32 = span.char_widths[..7].iter().sum();
                    assert!((widths - width).abs() < 0.05, "{context}");
                    if rise != 0.0 && show != "[(ank)] TJ" {
                        let raised = spans.iter().find(|span| span.text == "ank");
                        assert_eq!(raised.map(|span| span.text_rise), Some(rise), "{context}");
                    }
                }
            }
        }
    }
}
