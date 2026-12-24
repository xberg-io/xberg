//! Regression for #5046: a vertical text page whose ideographs are each drawn in their own
//! text operation reads each column top to bottom, columns right to left, prints every
//! character once, and is not turned into a table.

#![cfg(feature = "pdf")]

mod helpers;
use helpers::extract_bytes_document_blocking;
use xberg::{ExtractionConfig, OcrMode, OutputFormat};

const SIZE: f32 = 14.0;
const STEP: f32 = 22.4;
const COLUMNS: [&str; 3] = ["一丁丂七丄丅", "丆万丈三上下", "丌不与丏丐丑"];

fn build_pdf(content: &str) -> Vec<u8> {
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
        1 begincodespacerange <0000> <FFFF> endcodespacerange \
        1 beginbfrange <0041> <0080> <4E00> endbfrange endcmap end end";
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 6 0 R /F2 8 0 R >> >> >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!("<< /Length {} >>\nstream\n{cmap}\nendstream", cmap.len()),
        "<< /Type /Font /Subtype /Type0 /BaseFont /Vert /Encoding /Identity-V \
         /DescendantFonts [7 0 R] /ToUnicode 5 0 R >>"
            .to_string(),
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Vert /DW 1000 \
         /CIDSystemInfo << /Registry (Adobe) /Ordering (Identity) /Supplement 0 >> >>"
            .to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    let mut data = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::with_capacity(objects.len());
    for (number, body) in objects.iter().enumerate() {
        offsets.push(data.len());
        data.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", number + 1).as_bytes());
    }
    let start = data.len();
    data.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        data.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    data.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    data
}

/// The issue's PDF: three vertical columns of six ideographs, one `BT … Tj ET` per ideograph.
fn single_glyph_content() -> String {
    let mut content = String::new();
    for (column, _) in COLUMNS.iter().enumerate() {
        for row in 0..6 {
            let code = 0x41 + 6 * column + row;
            content.push_str(&format!(
                "BT /F1 {SIZE} Tf {:.1} {:.0} Td <{code:04X}> Tj ET\n",
                560.0 - STEP * column as f32,
                700.0 - SIZE * row as f32
            ));
        }
    }
    content
}

fn single_glyph_pdf() -> Vec<u8> {
    build_pdf(&single_glyph_content())
}

fn single_glyph_pdf_with_folio() -> Vec<u8> {
    let mut content = single_glyph_content();
    content.push_str("BT /F2 12 Tf 300 32 Td (12) Tj ET\n");
    build_pdf(&content)
}

/// A page of three rows by three columns of vertical two-glyph columns, so table reconstruction
/// sees three word rows and would build a grid if the vertical-page decline did not fire.
fn vertical_grid_pdf(with_folio: bool) -> Vec<u8> {
    let mut content = String::new();
    for (row, y) in [700.0_f32, 678.0, 656.0].iter().enumerate() {
        for (column, x) in [540.0_f32, 495.0, 450.0].iter().enumerate() {
            let code = 0x41 + 2 * (row * 3 + column);
            content.push_str(&format!(
                "BT /F1 {SIZE} Tf {x} {y} Td <{code:04X}{:04X}> Tj ET\n",
                code + 1
            ));
        }
    }
    if with_folio {
        content.push_str("BT /F2 12 Tf 300 32 Td (12) Tj ET\n");
    }
    build_pdf(&content)
}

/// Control: the same three columns drawn with one text operation per column.
fn whole_column_pdf() -> Vec<u8> {
    let mut content = String::new();
    for (column, _) in COLUMNS.iter().enumerate() {
        let codes: String = (0..6).map(|row| format!("{:04X}", 0x41 + 6 * column + row)).collect();
        content.push_str(&format!(
            "BT /F1 {SIZE} Tf {:.1} 700 Td <{codes}> Tj ET\n",
            560.0 - STEP * column as f32
        ));
    }
    build_pdf(&content)
}

fn extract(pdf: &[u8], output_format: OutputFormat) -> String {
    let config = ExtractionConfig {
        use_cache: false,
        output_format,
        ocr_mode: OcrMode::Disabled,
        ..Default::default()
    };
    extract_bytes_document_blocking(pdf, "application/pdf", &config)
        .expect("extract vertical-column PDF")
        .content
}

#[test]
fn issue_5046_single_glyph_columns_print_once_right_to_left_without_a_table() {
    let pdf = single_glyph_pdf();
    let markdown = extract(&pdf, OutputFormat::Markdown);
    assert_eq!(markdown.trim(), COLUMNS.concat(), "markdown output");
    assert!(
        !markdown.contains('|'),
        "vertical text columns must not be reconstructed as a table:\n{markdown}"
    );

    let plain = extract(&pdf, OutputFormat::Plain);
    assert_eq!(plain.trim(), COLUMNS.join(" "), "plain output");
}

#[test]
fn issue_5046_single_glyph_columns_match_whole_column_text_operations() {
    let single = single_glyph_pdf();
    let whole = whole_column_pdf();
    for (output_format, name) in [(OutputFormat::Markdown, "markdown"), (OutputFormat::Plain, "plain")] {
        assert_eq!(
            extract(&single, output_format.clone()).trim(),
            extract(&whole, output_format).trim(),
            "{name}: one text operation per glyph must read like one per column"
        );
    }
}

#[test]
fn issue_5046_vertical_columns_with_horizontal_folio_stay_text() {
    let markdown = extract(&single_glyph_pdf_with_folio(), OutputFormat::Markdown);
    assert!(
        !markdown.contains('|'),
        "a margin folio must not flip vertical text columns to a table:\n{markdown}"
    );
    let compact: String = markdown.chars().filter(|c| !c.is_whitespace()).collect();
    assert!(
        compact.starts_with(&COLUMNS.concat()),
        "vertical columns must stay together in right-to-left order:\n{markdown:?}"
    );
    assert!(
        compact.ends_with("12"),
        "the horizontal folio is still read after the columns:\n{markdown:?}"
    );
}

#[test]
fn issue_5046_vertical_grid_with_folio_is_not_reconstructed_as_table() {
    let markdown = extract(&vertical_grid_pdf(true), OutputFormat::Markdown);
    assert!(
        !markdown.contains('|'),
        "a page of vertical-writing columns with a margin folio must not become a table:\n{markdown}"
    );
    for code in 0x41_u32..=0x52 {
        let glyph = char::from_u32(0x4E00 + code - 0x41).expect("vertical fixture glyph");
        assert_eq!(
            markdown.matches(glyph).count(),
            1,
            "glyph {glyph:?} must print once:\n{markdown:?}"
        );
    }
    assert!(markdown.contains("12"), "margin folio missing:\n{markdown:?}");
}

#[test]
fn issue_5046_vertical_grid_without_folio_stays_text() {
    let markdown = extract(&vertical_grid_pdf(false), OutputFormat::Markdown);
    assert!(
        !markdown.contains('|'),
        "a page of vertical-writing columns must not become a table:\n{markdown}"
    );
}
