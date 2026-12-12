//! ISO 32000-1 Table 58: an ExtGState `/Font [fontRef size]` sets the text font and size
//! exactly like `Tf`, in both the renderer and text extraction (#4223).

mod common;

use common::build_pdf_from_objects;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::rendering::{RenderOptions, render_page};

/// The shown string; the font's `/Differences` read it as `TEXT_DECODED`, which a page in the
/// fallback font does not.
const TEXT: &str = "ABC";
const TEXT_DECODED: &str = "XYZ";

/// A one-page PDF with a Helvetica font object (5) that no page resource names. `font_resources`
/// is the page's `/Font` dictionary body and `ext_g_state` the body of `/GS0`.
fn pdf(content: &str, font_resources: &str, ext_g_state: &str) -> Vec<u8> {
    build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 150] /Contents 4 0 R \
                 /Resources << /Font << {font_resources} >> /ExtGState << /GS0 << {ext_g_state} >> >> >> >>"
            ),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ),
        (
            7,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [65 /P /Q /R] >> >>"
                .to_string(),
        ),
        (
            5,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
             /Encoding << /Type /Encoding /BaseEncoding /WinAnsiEncoding /Differences [65 /X /Y /Z] >> >>"
                .to_string(),
        ),
    ])
}

fn via_gs(font_entry: &str) -> Vec<u8> {
    pdf(&format!("/GS0 gs BT 20 60 Td ({TEXT}) Tj ET"), "", font_entry)
}

fn via_tf(size: u32) -> Vec<u8> {
    pdf(&format!("BT /F1 {size} Tf 20 60 Td ({TEXT}) Tj ET"), "/F1 5 0 R", "")
}

fn raster(bytes: Vec<u8>) -> Vec<u8> {
    let doc = PdfDocument::from_bytes(bytes).expect("fixture parses");
    render_page(&doc, 0, &RenderOptions::default().as_raw())
        .expect("page renders")
        .data
}

fn text(bytes: Vec<u8>) -> String {
    PdfDocument::from_bytes(bytes)
        .expect("fixture parses")
        .extract_text(0)
        .expect("page extracts")
}

/// The page of `via_gs` with no font selected: the fallback font at the default size.
fn without_font() -> Vec<u8> {
    // The unused /F9 keeps the page from being skipped as one without fonts, as a /Font entry does.
    pdf(&format!("/GS0 gs BT 20 60 Td ({TEXT}) Tj ET"), "/F9 5 0 R", "/ca 1")
}

#[test]
fn font_set_only_by_ext_g_state_renders_glyphs() {
    let blank = raster(pdf("", "", ""));
    let selected = raster(via_gs("/Font [5 0 R 24]"));
    assert_ne!(selected, blank);
    assert_ne!(selected, raster(without_font()));
}

#[test]
fn font_set_only_by_ext_g_state_extracts_the_text() {
    assert_eq!(text(via_gs("/Font [5 0 R 24]")).trim(), TEXT_DECODED);
    assert_ne!(text(without_font()).trim(), TEXT_DECODED);
}

#[test]
fn ext_g_state_font_renders_like_the_equivalent_tf() {
    assert_eq!(raster(via_gs("/Font [5 0 R 24]")), raster(via_tf(24)));
}

#[test]
fn ext_g_state_font_size_is_honored() {
    let small = raster(via_gs("/Font [5 0 R 12]"));
    assert_eq!(small, raster(via_tf(12)));
    assert_ne!(small, raster(via_gs("/Font [5 0 R 24]")));
}

#[test]
fn ext_g_state_font_extracts_with_the_size_of_the_equivalent_tf() {
    let size_of = |bytes: Vec<u8>| {
        let spans = PdfDocument::from_bytes(bytes)
            .expect("fixture parses")
            .extract_spans(0)
            .expect("page extracts");
        spans.iter().map(|span| span.font_size).collect::<Vec<_>>()
    };
    let sizes = size_of(via_gs("/Font [5 0 R 24]"));
    assert!(!sizes.is_empty());
    assert_eq!(sizes, size_of(via_tf(24)));
}

#[test]
fn malformed_ext_g_state_font_is_ignored() {
    let (ink, words) = (raster(without_font()), text(without_font()));
    for entry in [
        "/Font [5 0 R]",
        "/Font [5 0 R 24 1]",
        "/Font [99 0 R 24]",
        "/Font [5 0 R (big)]",
        "/Font [<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> 24]",
        "/Font 5",
    ] {
        assert_eq!(raster(via_gs(entry)), ink, "{entry}");
        assert_eq!(text(via_gs(entry)), words, "{entry}");
    }
}

/// A page showing `a` in a Type 3 font (object 5) whose glyph is a filled square; the font is
/// named by the page's `/F1` or selected through `/GS0`.
fn type3_page(content: &str, font_resources: &str, ext_g_state: &str) -> Vec<u8> {
    build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 150] /Contents 4 0 R \
                 /Resources << /Font << {font_resources} >> /ExtGState << /GS0 << {ext_g_state} >> >> >> >>"
            ),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ),
        (
            5,
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
             /CharProcs << /a 6 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> \
             /FirstChar 97 /LastChar 97 /Widths [1000] >>"
                .to_string(),
        ),
        (
            6,
            "<< /Length 28 >>\nstream\n1000 0 d0 0 0 1000 1000 re f\nendstream".to_string(),
        ),
    ])
}

#[test]
fn type3_font_selected_by_ext_g_state_paints_like_the_equivalent_tf() {
    let via_gs = raster(type3_page("/GS0 gs BT 20 60 Td (a) Tj ET", "", "/Font [5 0 R 40]"));
    let via_tf = raster(type3_page("BT /F1 40 Tf 20 60 Td (a) Tj ET", "/F1 5 0 R", ""));
    assert_ne!(via_gs, raster(pdf("", "", "")), "the glyph paints");
    assert_eq!(via_gs, via_tf);
}

/// `/F5` and `/F7` name the two fonts; the colliding variant names font 7 `/~gs#205#200`, which
/// decodes to `~gs 5 0`, the key an ExtGState reader would give font 5.
fn two_fonts(font7_name: &str, select_font5: &str) -> Vec<u8> {
    pdf(
        &format!("BT /{font7_name} 24 Tf 20 100 Td ({TEXT}) Tj ET {select_font5} BT 20 40 Td ({TEXT}) Tj ET"),
        &format!("/{font7_name} 7 0 R /F5 5 0 R"),
        "/Font [5 0 R 24]",
    )
}

#[test]
fn resource_named_like_the_synthetic_key_keeps_its_own_font() {
    let colliding = two_fonts("~gs#205#200", "/GS0 gs");
    let plain = two_fonts("F7", "/F5 24 Tf");
    assert_eq!(raster(colliding.clone()), raster(plain.clone()));
    let words = text(colliding);
    assert_eq!(words, text(plain));
    assert!(words.contains("PQR") && words.contains("XYZ"), "{words}");
}

fn type3_two_fonts(font7_name: &str, select_font5: &str) -> Vec<u8> {
    let glyph = |size: u32| {
        let procedure = format!("1000 0 d0 0 0 {size} {size} re f");
        format!("<< /Length {} >>\nstream\n{procedure}\nendstream", procedure.len())
    };
    let font = |procs: u32| {
        format!(
            "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
             /CharProcs << /a {procs} 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> \
             /FirstChar 97 /LastChar 97 /Widths [1000] >>"
        )
    };
    let content = format!("BT /{font7_name} 40 Tf 20 100 Td (a) Tj ET {select_font5} BT 20 20 Td (a) Tj ET");
    build_pdf_from_objects(&[
        (1, "<< /Type /Catalog /Pages 2 0 R >>".to_string()),
        (2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string()),
        (
            3,
            format!(
                "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 150] /Contents 4 0 R /Resources << /Font \
                 << /{font7_name} 7 0 R /F5 5 0 R >> /ExtGState << /GS0 << /Font [5 0 R 40] >> >> >> >>"
            ),
        ),
        (
            4,
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        ),
        (5, font(6)),
        (6, glyph(1000)),
        (7, font(8)),
        (8, glyph(400)),
    ])
}

#[test]
fn type3_font_selected_by_ext_g_state_beside_a_colliding_resource_paints_its_own_glyph() {
    let colliding = raster(type3_two_fonts("~gs#205#200", "/GS0 gs"));
    let plain = raster(type3_two_fonts("F7", "/F5 40 Tf"));
    assert_ne!(plain, raster(pdf("", "", "")), "the glyphs paint");
    assert_eq!(colliding, plain);
}
