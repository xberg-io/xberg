//! The #6197 generator: a heading whose letter spacing is a `TJ` offset after every letter, or a `Tc`.

use crate::common;
use xberg_native_pdf::PdfDocument;

const HEADING: &str = "TABLE OF WATER LEVELS";
const BODY: &str = "The harbor office reads the levels each morning.";

/// `show` draws the heading at 12pt in `font`, above a line of ordinary text.
fn document(font: &str, show: &str) -> PdfDocument {
    let content = format!("BT /{font} 12 Tf 1 0 0 1 72 700 Tm {show} 1 0 0 1 72 670 Tm ({BODY}) Tj ET");
    let bytes =
        common::build_pdf_with_standard_fonts(content.as_bytes(), b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]");
    PdfDocument::from_bytes(bytes).unwrap()
}

fn first_lines(show: &str) -> Vec<String> {
    let text = document("Helvetica", show).extract_text(0).unwrap();
    let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    lines.map(String::from).collect()
}

#[test]
fn a_heading_spaced_by_offsets_keeps_its_words() {
    for offset in [120, 130, 150, 200, 300, 400] {
        let strings: String = HEADING.chars().map(|c| format!("({c}) -{offset} ")).collect();
        assert_eq!(
            first_lines(&format!("[{strings}] TJ")),
            [HEADING, BODY],
            "offset -{offset}"
        );
    }
}

#[test]
fn a_heading_spaced_by_tc_keeps_its_words() {
    for gap in [0.12, 0.15, 0.3] {
        let show = format!("{:.3} Tc ({HEADING}) Tj 0 Tc", gap * 12.0);
        assert_eq!(first_lines(&show), [HEADING, BODY], "Tc {gap} em");
    }
}

/// The per-character path judges the same offsets: a space stands only where a word ends.
#[test]
fn the_characters_of_a_spaced_heading_hold_no_false_space() {
    let word_gap = "[(W) -150 (A) -150 (T) -150 (E) -150 (R) -400 (L) -150 (E) -150 (V) -150 (E) -150 (L) -150 (S)] TJ";
    let spaced: String = HEADING.chars().map(|c| format!("({c}) -150 ")).collect();
    for font in ["Helvetica", "Courier"] {
        for (show, heading) in [
            (format!("[{spaced}] TJ"), HEADING),
            (word_gap.to_string(), "WATER LEVELS"),
        ] {
            let chars = document(font, &show).extract_chars(0).unwrap();
            let text: String = chars.iter().filter(|c| c.bbox.y > 690.0).map(|c| c.char).collect();
            assert_eq!(text, heading, "{font}: {show}");
        }
    }
}
