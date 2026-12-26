use super::super::PdfDocument;
use super::pdf_fixtures::build_catalog_test_pdf;
use crate::converters::ConversionOptions;
use crate::geometry::Rect;
use crate::layout::RectFilterMode;

/// Three columns of three CJK glyphs, read right to left. The leftmost column is a pagination
/// artifact.
fn vertical_page() -> PdfDocument {
    let stream = "BT /F1 18 Tf 1 0 0 1 116 722 Tm (A) Tj 1 0 0 1 116 700 Tm (B) Tj 1 0 0 1 116 678 Tm (C) Tj \
                  1 0 0 1 89 722 Tm (D) Tj 1 0 0 1 89 700 Tm (E) Tj 1 0 0 1 89 678 Tm (F) Tj ET \
                  /Artifact << /Type /Pagination >> BDC BT /F1 18 Tf 1 0 0 1 62 722 Tm (G) Tj \
                  1 0 0 1 62 700 Tm (H) Tj 1 0 0 1 62 678 Tm (I) Tj ET EMC";
    let content = format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len());
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap\n\
                1 begincodespacerange\n<00> <FF>\nendcodespacerange\n\
                9 beginbfchar\n<41> <4E00>\n<42> <4E8C>\n<43> <4E09>\n<44> <56DB>\n<45> <4E94>\n\
                <46> <516D>\n<47> <4E03>\n<48> <516B>\n<49> <4E5D>\nendbfchar\n\
                endcmap CMapName currentdict /CMap defineresource pop end end";
    let to_unicode = format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len());
    let pdf = build_catalog_test_pdf(
        b"<< /Type /Catalog /Pages 2 0 R >>",
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        &[
            (
                3,
                b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 800] \
                   /Resources << /Font << /F1 4 0 R >> >> /Contents 5 0 R >>",
            ),
            (
                4,
                b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R >>",
            ),
            (5, content.as_bytes()),
            (6, to_unicode.as_bytes()),
        ],
    );
    PdfDocument::from_bytes(pdf).expect("open the vertical page")
}

fn text(options: &ConversionOptions) -> String {
    vertical_page()
        .extract_text_with_options(0, options)
        .expect("extract the vertical page")
}

#[test]
fn vertical_text_honours_the_regions_and_artifact_choice() {
    assert_eq!(text(&ConversionOptions::default()), "一二三四五六七八九");

    let right_column = ConversionOptions {
        include_region: Some((Rect::new(110.0, 600.0, 40.0, 200.0), RectFilterMode::Intersects)),
        ..Default::default()
    };
    assert_eq!(text(&right_column), "一二三");

    let without_top_row = ConversionOptions {
        exclude_regions: vec![Rect::new(0.0, 725.0, 200.0, 40.0)],
        ..Default::default()
    };
    assert_eq!(text(&without_top_row), "二三五六八九");

    let without_artifacts = ConversionOptions {
        include_artifacts: false,
        ..Default::default()
    };
    assert_eq!(text(&without_artifacts), "一二三四五六");
}
