//! Two glyph runs shown by separate `Tm` + `Tj` operators on one baseline in a proportional font.
//!
//! The `Operator::Tm` continuation in `extractors/text/operators.rs` joins runs on one baseline into
//! one buffer. A gap of 0.85 of the word space (the space the font declares, never under 0.278 em)
//! ends the run, so the span merge reads two words; a seam under it stays in the run
//! (`table_cell_word_seam.rs` pins a seam of 0.70 of Helvetica's word space). A jump past the
//! column gap ends the run on its own.

use xberg_native_pdf::document::PdfDocument;

/// `A` and `B`, each 600/1000 em wide, in a proportional Helvetica font,
/// shown via two separate `Tm`+`Tj` operators on the same baseline,
/// separated by `gap` points measured from the end of `A`'s declared advance
/// to the start of `B`.
fn two_glyphs_pdf(gap: f32) -> Vec<u8> {
    two_runs_pdf("A", "B", gap)
}

/// `first` and `second`, runs of `A` and `B`, each shown by its own `Tm` + `Tj` on one baseline,
/// `gap` points apart.
fn two_runs_pdf(first: &str, second: &str, gap: f32) -> Vec<u8> {
    const FONT_SIZE: f32 = 12.0;
    const GLYPH_WIDTH_PT: f32 = 7.2;
    let x_a = 100.0f32;
    let x_b = x_a + GLYPH_WIDTH_PT * first.len() as f32 + gap;

    let mut content = Vec::new();
    content.extend_from_slice(format!("BT /F1 {FONT_SIZE} Tf\n").as_bytes());
    content.extend_from_slice(format!("1 0 0 1 {x_a} 500 Tm ({first}) Tj\n").as_bytes());
    content.extend_from_slice(format!("1 0 0 1 {x_b} 500 Tm ({second}) Tj\n").as_bytes());
    content.extend_from_slice(b"ET");

    build_minimal_pdf(&content)
}

/// Hand-assemble a one-page PDF with a single Type1 Helvetica (proportional,
/// NOT monospace) font whose glyphs `A` (65) and `B` (66) are both declared
/// at 600/1000 em, matching `tests/adjacent_span_merge.rs`'s fixture.
fn build_minimal_pdf(content: &[u8]) -> Vec<u8> {
    let mut pdf = b"%PDF-1.4\n".to_vec();

    let off1 = pdf.len();
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    let off2 = pdf.len();
    pdf.extend_from_slice(b"2 0 obj\n<< /Type /Pages /Kids [3 0 R] /Count 1 >>\nendobj\n");

    let off3 = pdf.len();
    pdf.extend_from_slice(
        b"3 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
          /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>\nendobj\n",
    );

    let off4 = pdf.len();
    pdf.extend_from_slice(format!("4 0 obj\n<< /Length {} >>\nstream\n", content.len()).as_bytes());
    pdf.extend_from_slice(content);
    pdf.extend_from_slice(b"\nendstream\nendobj\n");

    let off5 = pdf.len();
    pdf.extend_from_slice(
        b"5 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
          /Encoding /WinAnsiEncoding /FirstChar 65 /LastChar 66 /Widths [600 600] >>\nendobj\n",
    );

    let xref_pos = pdf.len();
    let offsets = [0usize, off1, off2, off3, off4, off5];
    pdf.extend_from_slice(format!("xref\n0 {}\n", offsets.len()).as_bytes());
    pdf.extend_from_slice(format!("{:010} 65535 f\r\n", 0).as_bytes());
    for &off in &offsets[1..] {
        pdf.extend_from_slice(format!("{off:010} 00000 n\r\n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            offsets.len(),
            xref_pos
        )
        .as_bytes(),
    );
    pdf
}

/// A gap of a word space or more between two runs of two glyphs reads as two tokens, under the
/// column gap too (`max(3 x font size, 30 pt)` = 36 pt here). The gaps are 0.6 em and 1.67 em in
/// Helvetica, whose word space is 0.278 em.
#[test]
fn proportional_tm_gap_of_a_word_space_or_more_between_two_runs_does_not_glue() {
    for gap in [7.2f32, 20.0] {
        let doc = PdfDocument::from_bytes(two_runs_pdf("AB", "BA", gap)).expect("open fixture");
        let text = doc.extract_text(0).expect("extract_text");
        assert_eq!(text.trim(), "AB BA", "gap={gap}pt must not glue, got {text:?}");
    }
}

/// Two single glyphs at the same gaps are the operators of a two-letter word placed letter by
/// letter, so they stay one token, as before.
#[test]
fn proportional_tm_per_glyph_gap_under_the_column_gap_stays_one_token() {
    for gap in [7.2f32, 20.0] {
        let doc = PdfDocument::from_bytes(two_glyphs_pdf(gap)).expect("open fixture");
        let text = doc.extract_text(0).expect("extract_text");
        assert_eq!(text.trim(), "AB", "gap={gap}pt must stay one token, got {text:?}");
    }
}

/// A seam under a word space is kerning inside one word: the two glyphs stay one token.
#[test]
fn proportional_tm_per_glyph_seam_under_a_word_space_stays_glued() {
    for gap in [0.0f32, 0.6, 1.2] {
        let doc = PdfDocument::from_bytes(two_glyphs_pdf(gap)).expect("open fixture");
        let text = doc.extract_text(0).expect("extract_text");
        assert_eq!(text.trim(), "AB", "gap={gap}pt must stay glued, got {text:?}");
    }
}

/// A jump past the column gap is a new run, so the glyphs read as two tokens.
#[test]
fn jump_past_the_column_gap_ends_the_run() {
    for gap in [50.0f32, 100.0] {
        let doc = PdfDocument::from_bytes(two_glyphs_pdf(gap)).expect("open fixture");
        let text = doc.extract_text(0).expect("extract_text");
        assert_eq!(text.trim(), "A B", "gap={gap}pt must not glue, got {text:?}");
    }
}
