use super::{render_margin_text_ink_rasters, render_text_ink_rasters};
use crate::document::PdfDocument;

const DARK: u8 = 128;

fn pdf(content: &str, extra_objects: &[&str], font_resource: &str) -> PdfDocument {
    let mut objects = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R \
             /Resources << /Font << /F1 {font_resource} >> >> >>"
        ),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    objects.extend(extra_objects.iter().map(|object| (*object).to_string()));
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend_from_slice(format!("{} 0 obj\n{object}\nendobj\n", index + 1).as_bytes());
    }
    let xref = bytes.len();
    bytes.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(bytes).expect("open fixture PDF")
}

fn text_pdf(content: &str) -> PdfDocument {
    pdf(content, &[], "5 0 R")
}

fn dark(raster: &[u8]) -> usize {
    raster.iter().filter(|&&value| value < DARK).count()
}

#[test]
fn glyph_ink_appears_only_in_the_drawn_raster() {
    let rasters = render_text_ink_rasters(&text_pdf("BT /F1 60 Tf 20 80 Td (HHH) Tj ET"), 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert!(dark(&rasters.drawn) > 100, "the text paints");
    assert_eq!(dark(&rasters.without_glyphs), 0);
}

#[test]
fn invisible_text_leaves_both_rasters_equal() {
    let rasters = render_text_ink_rasters(
        &text_pdf("BT /F1 60 Tf 3 Tr 20 80 Td (HHH) Tj ET"),
        0,
        72,
        1 << 26,
        || false,
    )
    .unwrap()
    .unwrap();
    assert_eq!(dark(&rasters.drawn), 0);
    assert_eq!(rasters.drawn, rasters.without_glyphs);
}

#[test]
fn text_used_only_as_a_clip_still_clips_what_is_painted_through_it() {
    let rasters = render_text_ink_rasters(
        &text_pdf("q BT /F1 120 Tf 7 Tr 20 60 Td (H) Tj ET 0 g 0 0 200 200 re f Q"),
        0,
        72,
        1 << 26,
        || false,
    )
    .unwrap()
    .unwrap();
    let inked = dark(&rasters.without_glyphs);
    assert!(inked > 100, "the fill shows through the glyph-shaped clip");
    assert!(inked < 200 * 200 / 2, "and only through it: {inked}");
    assert_eq!(rasters.drawn, rasters.without_glyphs);
}

#[test]
fn type3_glyph_ink_stays_in_the_glyph_free_raster() {
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                /CharProcs << /a 7 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> \
                /FirstChar 97 /LastChar 97 /Widths [1000] >>";
    let char_proc = "<< /Length 38 >>\nstream\n1000 0 0 0 800 800 d1 0 0 800 800 re f\nendstream";
    let document = pdf("BT /F1 60 Tf 20 80 Td (aaa) Tj ET", &[font, char_proc], "6 0 R");
    let rasters = render_text_ink_rasters(&document, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert!(dark(&rasters.drawn) > 100);
    assert!(
        dark(&rasters.without_glyphs) > 100,
        "Type3 paint is not treated as glyph ink"
    );
}

#[test]
fn margin_proof_separates_faint_text_and_a_gray_cover() {
    let faint = text_pdf("0.9 g BT /F1 60 Tf 20 80 Td (HHH) Tj ET");
    let faint = render_margin_text_ink_rasters(&faint, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert!(faint.changed.contains(&1));

    let covered = text_pdf("0 g BT /F1 60 Tf 20 80 Td (HHH) Tj ET 0.5 g 0 0 200 200 re f");
    let covered = render_margin_text_ink_rasters(&covered, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert!(
        covered.changed.iter().all(|&pixel| pixel == 0),
        "the gray cover is not glyph ink"
    );
}

#[test]
fn margin_proof_detects_different_colors_with_equal_luminance() {
    let red = [244, 0, 0, 255];
    let purple = [168, 0, 216, 255];
    assert_eq!(
        super::text_contrast_probe::luminance(&red),
        super::text_contrast_probe::luminance(&purple)
    );
    let document = text_pdf(
        "0.6588235294 0 0.8470588235 rg 0 0 200 200 re f \
         0.9568627451 0 0 rg BT /F1 60 Tf 20 80 Td (HHH) Tj ET",
    );
    let mask = render_margin_text_ink_rasters(&document, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert!(mask.changed.iter().filter(|&&pixel| pixel == 1).count() > 100);
    let gray = render_text_ink_rasters(&document, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert!(
        gray.drawn
            .iter()
            .zip(&gray.without_glyphs)
            .all(|(a, b)| a.abs_diff(*b) < 51)
    );
}

#[test]
fn margin_proof_removes_type3_glyphs_but_preserves_their_cover() {
    let font = "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] \
                /CharProcs << /a 7 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> \
                /FirstChar 97 /LastChar 97 /Widths [1000] >>";
    let char_proc = "<< /Length 38 >>\nstream\n1000 0 0 0 800 800 d1 0 0 800 800 re f\nendstream";
    let visible = pdf("BT /F1 60 Tf 20 80 Td [(a) 100 (a)] TJ ET", &[font, char_proc], "6 0 R");
    let visible = render_margin_text_ink_rasters(&visible, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert!(visible.changed.iter().filter(|&&pixel| pixel == 1).count() > 100);

    let covered = pdf(
        "BT /F1 60 Tf 20 80 Td (aaa) Tj ET 0.5 g 0 0 200 200 re f",
        &[font, char_proc],
        "6 0 R",
    );
    let covered = render_margin_text_ink_rasters(&covered, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert!(covered.changed.iter().all(|&pixel| pixel == 0));
}

#[test]
fn a_cancelled_render_returns_nothing() {
    let document = text_pdf("BT /F1 60 Tf 20 80 Td (HHH) Tj ET");
    assert!(
        render_text_ink_rasters(&document, 0, 72, 1 << 26, || true)
            .unwrap()
            .is_none()
    );
}

#[test]
fn a_render_without_images_keeps_the_text_and_drops_the_picture_under_it() {
    let document = text_pdf(
        "q 200 0 0 200 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID \u{40} EI Q 0 g BT /F1 60 Tf 20 80 Td (HHH) Tj ET",
    );
    let with_images = render_text_ink_rasters(&document, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    assert_eq!(dark(&with_images.drawn), 200 * 200, "the dark picture covers the page");
    let (width, height, without_images) = super::render_page_without_images(&document, 0, 72, 1 << 26).unwrap();
    assert_eq!((width, height), (200, 200));
    let text_ink = dark(&without_images);
    assert!(text_ink > 100, "the text still paints: {text_ink}");
    assert!(text_ink < 200 * 200 / 2, "the picture does not: {text_ink}");
}

#[test]
fn a_render_without_images_leaves_out_an_image_mask() {
    let document = text_pdf(
        "q 200 0 0 200 0 0 cm 0 g BI /W 1 /H 1 /IM true /BPC 1 ID \u{0} EI Q 0 g BT /F1 60 Tf 20 80 Td (HHH) Tj ET",
    );
    let with_images = render_text_ink_rasters(&document, 0, 72, 1 << 26, || false)
        .unwrap()
        .unwrap();
    let drawn = dark(&with_images.drawn);
    assert!(drawn > 200 * 200 / 2, "the mask paints the page: {drawn}");
    let (_, _, without_images) = super::render_page_without_images(&document, 0, 72, 1 << 26).unwrap();
    let left = dark(&without_images);
    assert!(left > 100, "the text still paints: {left}");
    assert!(left < 200 * 200 / 2, "the mask is left out: {left}");
}
