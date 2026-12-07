//! Issue #3929: lecture-slide code was written as `$...$` inline math. A paragraph set entirely
//! in a monospace font reads no inline math, and neither does an assignment closed by a semicolon
//! that carries a cue of code; a formula a Beamer slide sets in its sans text font still reads as
//! math. The text sits inside a Form XObject, as on a `pdfpages` handout, so the monospace test
//! has to see the font the form's alias names.

#![cfg(feature = "pdf")]

mod helpers;

use helpers::extract_bytes_document_blocking;
use xberg::core::config::{ExtractionConfig, OutputFormat};

/// One A4 page that draws one Form XObject. `fonts` are the form's `/BaseFont`s under the
/// aliases `/F0`, `/F1`, ...; each line is `(font index, x, row, text)`, rows 40pt apart.
fn form_page_pdf(fonts: &[&str], lines: &[(usize, u32, u32, &str)]) -> Vec<u8> {
    let form_stream: String = lines
        .iter()
        .map(|(font, x, row, text)| format!("BT /F{font} 11 Tf 1 0 0 1 {x} {} Tm ({text}) Tj ET\n", 700 - 40 * row))
        .collect();
    let font_resources: String = (0..fonts.len())
        .map(|index| format!("/F{index} {} 0 R ", 6 + index))
        .collect();
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 595 842] /Contents 4 0 R \
         /Resources << /XObject << /Im1 5 0 R >> >> >>"
            .to_string(),
        stream("", "q /Im1 Do Q\n"),
        stream(
            &format!("/Type /XObject /Subtype /Form /BBox [0 0 595 842] /Resources << /Font << {font_resources}>> >>"),
            &form_stream,
        ),
    ];
    objects.extend(
        fonts
            .iter()
            .map(|base_font| format!("<< /Type /Font /Subtype /Type1 /BaseFont /{base_font} >>")),
    );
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

fn stream(dict: &str, content: &str) -> String {
    format!("<< {dict} /Length {} >>\nstream\n{content}endstream", content.len())
}

fn markdown(fonts: &[&str], lines: &[(usize, u32, u32, &str)]) -> String {
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        use_cache: false,
        ..Default::default()
    };
    extract_bytes_document_blocking(&form_page_pdf(fonts, lines), "application/pdf", &config)
        .expect("the fixture must extract")
        .content
}

const CODE: &str = "n = n - 1";

/// A bullet item, then the one line `CODE` in `code_font` and a line of prose. The bullet makes the
/// line above `CODE` a list item, so `CODE` stands as a paragraph of its own; a slide's bullet is a
/// CMSY glyph, which no longer bears on inline math. One line, because two or more monospace lines
/// in a row are read as a code block, which reads no inline math either way.
fn bullet_and_code(code_font: &str) -> String {
    markdown(
        &["NKMUHG+CMR10", "QWERTY+CMSY10", code_font],
        &[
            (1, 72, 0, "\\017"),
            (0, 84, 0, "The loop counts down"),
            (2, 84, 1, CODE),
            (0, 84, 2, "until it reaches zero"),
        ],
    )
}

#[test]
fn a_code_line_set_in_a_typewriter_font_is_not_math() {
    let markdown = bullet_and_code("ABCDEF+CMTT10");
    assert_eq!(markdown.matches('$').count(), 0, "{markdown}");
    assert!(markdown.contains(CODE), "{markdown}");
}

#[test]
fn the_same_code_in_a_text_font_reads_as_math() {
    let markdown = bullet_and_code("ABCDEF+CMR10");
    assert!(markdown.contains(&format!("${CODE}$")), "{markdown}");
}

#[test]
fn a_formula_a_beamer_slide_sets_in_its_sans_font_stays_math() {
    let markdown = markdown(&["NKMUHG+CMSS10"], &[(0, 72, 0, "Let x = 2y hold for every point")]);
    assert!(markdown.contains("$x = 2y$"), "{markdown}");
}

#[test]
fn declared_statements_closed_by_a_semicolon_are_not_math() {
    let markdown = markdown(
        &["DejaVuSans"],
        &[(0, 72, 0, "int x = 512; int y = 200;"), (0, 72, 1, "int l1 = 50;")],
    );
    assert_eq!(markdown.matches('$').count(), 0, "{markdown}");
}
