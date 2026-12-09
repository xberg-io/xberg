//! Issue #3971: a word processor sets an equation in a font whose family ends in `Math`, each
//! word its own text run with no space glyph. The page's math is rebuilt as TeX, and a fraction
//! whose parts are phrases kept none of their word spaces (`\frac{studentsreaching...}{...}`).
//! The same page in a text font is the control.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

const NUMERATOR: &str = "students reaching proficiency";
const DENOMINATOR: &str = "number of students tested";

/// Width of every glyph of the equation font but the space, in thousandths of an em.
const GLYPH_WIDTH: f32 = 500.0;
/// Width of the equation font's space glyph, which no run draws, in thousandths of an em.
const SPACE_WIDTH: f32 = 250.0;

fn stream(content: &str) -> String {
    format!("<< /Length {} >>\nstream\n{content}endstream", content.len())
}

/// `text`'s words in font `/F1` at `size` on `baseline` from `x`, each its own run `gap` points
/// after the last; the content and the x where the last word ends.
fn word_runs(text: &str, size: f32, x: f32, baseline: f32, gap: f32) -> (String, f32) {
    let mut x = x;
    let mut content = String::new();
    for word in text.split_whitespace() {
        content.push_str(&format!("BT /F1 {size} Tf 1 0 0 1 {x} {baseline} Tm ({word}) Tj ET\n"));
        x += word.len() as f32 * size * GLYPH_WIDTH / 1000.0 + gap;
    }
    (content, x - gap)
}

/// A letter page with a line of prose, the displayed equation
/// `Participant Rate = NUMERATOR / DENOMINATOR` set in `equation_font`, and a closing line.
fn equation_page_pdf(equation_font: &str) -> Vec<u8> {
    let (base, end) = word_runs("Participant Rate =", 11.0, 100.0, 500.0, 3.0);
    let (numerator, _) = word_runs(NUMERATOR, 8.0, end + 6.0, 508.0, 2.4);
    let (denominator, _) = word_runs(DENOMINATOR, 8.0, end + 6.0, 492.0, 2.4);
    let content = format!(
        "BT /F0 11 Tf 1 0 0 1 72 560 Tm (The indicator is computed below.) Tj ET\n{base}{numerator}{denominator}\
         BT /F0 11 Tf 1 0 0 1 72 440 Tm (Rates are reported once a year.) Tj ET\n"
    );
    let widths = format!("{SPACE_WIDTH} {}", vec![format!("{GLYPH_WIDTH}"); 94].join(" "));
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F0 5 0 R /F1 6 0 R >> >> >>"
            .to_string(),
        stream(&content),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
        format!(
            "<< /Type /Font /Subtype /Type1 /BaseFont /{equation_font} /FirstChar 32 /LastChar 126 /Widths [{widths}] >>"
        ),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in &offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

fn plain_text(equation_font: &str) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Plain,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&equation_page_pdf(equation_font), "application/pdf", &config)
        .expect("the fixture must extract")
        .content
}

#[test]
fn a_wordy_fraction_in_a_math_font_keeps_its_word_spaces() {
    let text = plain_text("ABCDEF+CambriaMath");
    assert!(
        text.contains("\\frac{students\\ reaching\\ proficiency}{number\\ of\\ students\\ tested}"),
        "{text}"
    );
    assert!(text.contains("Participant\\ Rate="), "{text}");
}

#[test]
fn the_same_equation_in_a_text_font_keeps_its_words() {
    let text = plain_text("Times-Roman");
    for phrase in [NUMERATOR, DENOMINATOR, "Participant Rate ="] {
        assert!(text.contains(phrase), "{phrase} in {text}");
    }
}
