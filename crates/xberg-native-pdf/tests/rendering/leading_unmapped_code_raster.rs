//! A code with no Unicode value at the start of a run moves the glyphs after it, not the gap behind them.

use crate::common;

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::rendering::{RenderOptions, render_page};

/// The leftmost dark column and topmost dark row of a page that shows `shown` in a font with no embedded program,
/// whose `/ToUnicode` maps only code 2, to "A". One code advances 100 pixels.
fn ink_origin(encoding: &str, shown: &str) -> (u32, u32) {
    let content = format!("BT /F1 100 Tf 150 250 Td <{shown}> Tj ET");
    let cmap = "1 begincodespacerange <0000> <FFFF> endcodespacerange 1 beginbfchar <0002> <0041> endbfchar";
    let pdf = common::build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 400 300] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .to_string(),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ),
        (
            5,
            format!(
                "<< /Type /Font /Subtype /Type0 /BaseFont /Helvetica /Encoding /{encoding} \
                 /DescendantFonts [6 0 R] /ToUnicode 7 0 R >>"
            ),
        ),
        (
            6,
            "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Helvetica /DW 1000 \
             /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
                .to_string(),
        ),
        (7, format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len())),
    ]);
    let document = PdfDocument::from_bytes(pdf).expect("open");
    let rendered = render_page(&document, 0, &RenderOptions::with_dpi(72)).expect("render");
    let image = image::load_from_memory(&rendered.data).expect("PNG").to_rgba8();
    let dark = || image.enumerate_pixels().filter(|(_, _, pixel)| pixel[0] < 128);
    let left = dark().map(|(x, _, _)| x).min().expect("the page paints a glyph");
    let top = dark().map(|(_, y, _)| y).min().expect("the page paints a glyph");
    (left, top)
}

#[test]
fn a_leading_unmapped_code_shifts_the_first_glyph() {
    let shift = ink_origin("Identity-H", "00010002").0 - ink_origin("Identity-H", "0002").0;
    assert!((99..=101).contains(&shift), "shift {shift}");
}

#[test]
fn a_leading_unmapped_code_shifts_the_first_vertical_glyph_down() {
    let shift = ink_origin("Identity-V", "00010002").1 - ink_origin("Identity-V", "0002").1;
    assert!((99..=101).contains(&shift), "shift {shift}");
}
