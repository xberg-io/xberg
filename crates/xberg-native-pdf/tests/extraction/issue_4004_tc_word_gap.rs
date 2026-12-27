//! The #4004 generator: a producer opens a word gap with `Tc` between text shows.

use crate::common;
use xberg_native_pdf::PdfDocument;

const PAIRS: [(&str, &str); 6] = [
    ("barnel", "cottum"),
    ("lodrin", "pavent"),
    ("mistol", "ruvane"),
    ("tindal", "okrefa"),
    ("gelmor", "hunsip"),
    ("zabrey", "vokint"),
];

fn generator_pdf(gap_em: f32) -> Vec<u8> {
    let mut content = String::from("BT\n/Helvetica 10 Tf\n");
    for (index, &(first, second)) in PAIRS.iter().enumerate() {
        let y = 740 - 40 * index;
        content.push_str(&format!(
            "1 0 0 1 72 {y} Tm 0 Tc ({}) Tj {:.2} Tc ({}) Tj 0 Tc ({second}) Tj\n",
            &first[..first.len() - 1],
            gap_em * 10.0,
            &first[first.len() - 1..],
        ));
    }
    content.push_str("ET\n");
    common::build_pdf_with_standard_fonts(content.as_bytes(), b"/Type /Page /Parent 2 0 R /MediaBox [0 0 612 792]")
}

fn words(gap_em: f32) -> Vec<String> {
    let pdf = PdfDocument::from_bytes(generator_pdf(gap_em)).unwrap();
    pdf.extract_text(0)
        .unwrap()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

#[test]
fn issue_generator_word_pairs_split_at_a_quarter_em_gap() {
    let expected: Vec<String> = PAIRS
        .iter()
        .flat_map(|(first, second)| [first.to_string(), second.to_string()])
        .collect();
    for gap in [0.25, 0.35, 0.5, 1.0] {
        assert_eq!(words(gap), expected, "gap {gap} em");
    }
}

#[test]
fn issue_generator_word_pairs_stay_fused_at_a_narrow_gap() {
    let expected: Vec<String> = PAIRS.iter().map(|(first, second)| format!("{first}{second}")).collect();
    assert_eq!(words(0.05), expected);
}
