//! Regression for #4866: a vertical-writing column near the left page edge must survive
//! extraction. Its advance runs down the page, not leftward, so its span box must cover the
//! physical column rather than treating the signed vertical advance as a horizontal width.

use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::geometry::Rect;

const START_Y: f32 = 620.0;
const GREEK: &str = "αβγδεζηθικ";
const GREEK_FIVE: &str = "αβγδε";

fn build_pdf(content: &str) -> Vec<u8> {
    let cmap = "/CIDInit /ProcSet findresource begin 12 dict begin begincmap \
        1 begincodespacerange <0000> <FFFF> endcodespacerange \
        1 beginbfrange <0041> <0054> <03B1> endbfrange endcmap end end";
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
        "<< /Type /Font /Subtype /CIDFontType2 /BaseFont /Vert /DW 600 \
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

fn column_content(x: f32, size: f32, letters: usize) -> String {
    column_content_from(x, size, 0, letters)
}

fn column_content_from(x: f32, size: f32, first: usize, letters: usize) -> String {
    let codes: String = (0..letters).map(|i| format!("{:04X}", 0x41 + first + i)).collect();
    format!("BT /F1 {size} Tf {x} {START_Y} Td <{codes}> Tj ET\n")
}

fn assert_column_is_read(x: f32, size: f32, letters: usize, expected: &str) {
    let pdf = build_pdf(&column_content(x, size, letters));
    let doc = PdfDocument::from_bytes(pdf).expect("parse vertical column PDF");
    let spans = doc.extract_spans(0).expect("extract spans");
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<String>(),
        expected,
        "column at x={x}, {letters} letters of {size} pt was lost"
    );
    assert_eq!(spans.len(), 1, "column at x={x} should stay one span: {spans:?}");
    let span = &spans[0];
    let length = size * letters as f32;
    assert_eq!(span.wmode, 1);
    assert!(
        span.bbox.width > 0.0 && span.bbox.height > 0.0,
        "vertical span at x={x} has a non-positive box: {:?}",
        span.bbox
    );
    assert!(
        (span.bbox.x - x).abs() < 0.05 && (span.bbox.y - (START_Y - length)).abs() < 0.05,
        "vertical span at x={x} is not on its column: {:?}",
        span.bbox
    );
    assert!(
        (span.bbox.height - length).abs() < 0.05,
        "vertical span at x={x} has height {}, expected {length}",
        span.bbox.height
    );
    assert_eq!(doc.extract_text(0).expect("extract text"), expected);
}

#[test]
fn vertical_column_is_read_at_every_x_position_on_the_page() {
    for x in [
        50.0, 100.0, 150.0, 190.0, 195.0, 205.0, 210.0, 250.0, 330.0, 450.0, 550.0, 600.0,
    ] {
        assert_column_is_read(x, 20.0, 10, GREEK);
    }
}

#[test]
fn shorter_vertical_columns_keep_the_same_x_rule() {
    for x in [60.0, 90.0, 110.0, 150.0] {
        assert_column_is_read(x, 20.0, 5, GREEK_FIVE);
        assert_column_is_read(x, 10.0, 10, GREEK);
    }
}

#[test]
fn vertical_tj_array_column_near_the_left_edge_is_read() {
    let codes: String = (0..10).map(|i| format!("{:04X}", 0x41 + i)).collect();
    let content = format!("BT /F1 20 Tf 100 {START_Y} Td [<{codes}>] TJ ET\n");
    let doc = PdfDocument::from_bytes(build_pdf(&content)).expect("parse vertical TJ array PDF");
    let spans = doc.extract_spans(0).expect("extract spans");
    assert_eq!(doc.extract_text(0).expect("extract text"), GREEK);
    assert_eq!(spans.len(), 1, "{spans:?}");
    let span = &spans[0];
    assert_eq!(span.bbox, Rect::new(100.0, START_Y - 200.0, 20.0, 200.0));
    assert_eq!(span.char_widths.len(), 10);
    assert!(
        span.char_widths.iter().all(|width| (width + 20.0).abs() < 0.01),
        "{:?}",
        span.char_widths
    );
}

fn codes() -> String {
    (0..10).map(|i| format!("{:04X}", 0x41 + i)).collect()
}

fn assert_scaled_column(content: &str, bbox: Rect, char_width: f32) {
    let doc = PdfDocument::from_bytes(build_pdf(content)).expect("parse scaled vertical PDF");
    let spans = doc.extract_spans(0).expect("extract spans");
    assert_eq!(doc.extract_text(0).expect("extract text"), GREEK);
    assert_eq!(spans.len(), 1, "{spans:?}");
    let span = &spans[0];
    assert!(
        (span.bbox.x - bbox.x).abs() < 0.01
            && (span.bbox.y - bbox.y).abs() < 0.01
            && (span.bbox.width - bbox.width).abs() < 0.01
            && (span.bbox.height - bbox.height).abs() < 0.01,
        "{:?} != {bbox:?}: {span:?}",
        span.bbox
    );
    assert_eq!(span.char_widths.len(), 10);
    assert!(
        span.char_widths.iter().all(|width| (width - char_width).abs() < 0.01),
        "{:?}",
        span.char_widths
    );
}

#[test]
fn vertical_column_under_scaled_ctm_uses_rendered_text_x_extent() {
    let content = format!("q 2 0 0 1 0 0 cm BT /F1 20 Tf 50 600 Td <{}> Tj ET Q\n", codes());
    assert_scaled_column(&content, Rect::new(100.0, 400.0, 40.0, 200.0), -20.0);
}

#[test]
fn vertical_column_under_sheared_ctm_includes_across_y_extent() {
    let content = format!("q 1 1 0 1 0 0 cm BT /F1 20 Tf 100 600 Td <{}> Tj ET Q\n", codes());
    assert_scaled_column(&content, Rect::new(100.0, 500.0, 20.0, 220.0), -20.0);
}

#[test]
fn vertical_column_with_scaled_text_y_axis_scales_height_and_char_widths() {
    let content = format!("q 1 0 0 2 0 0 cm BT /F1 20 Tf 50 300 Td <{}> Tj ET Q\n", codes());
    assert_scaled_column(&content, Rect::new(50.0, 200.0, 20.0, 400.0), -40.0);
}

#[test]
fn vertical_column_with_collapsed_text_x_axis_has_zero_width() {
    let content = format!("q 0 0 0 1 100 0 cm BT /F1 20 Tf 0 600 Td <{}> Tj ET Q\n", codes());
    assert_scaled_column(&content, Rect::new(100.0, 400.0, 0.0, 200.0), -20.0);
}

#[test]
fn vertical_column_horizontal_scaling_widens_only_the_across_extent() {
    let content = format!("BT /F1 20 Tf 150 Tz 50 600 Td <{}> Tj ET\n", codes());
    assert_scaled_column(&content, Rect::new(50.0, 400.0, 30.0, 200.0), -20.0);
}

/// #4944: TopToBottom reading order starts a vertical column at its top/start, not at its lower
/// edge, and reads columns starting on one line right-to-left: the column at x=500 (12 glyphs)
/// first, then x=470 (6 glyphs), then x=440 (9 glyphs). ~keep
fn vertical_columns_pdf() -> Vec<u8> {
    build_pdf(
        &[
            column_content_from(500.0, 20.0, 0, 12),
            column_content_from(470.0, 20.0, 12, 6),
            column_content_from(440.0, 20.0, 0, 9),
        ]
        .concat(),
    )
}

fn equal_height_vertical_columns_pdf() -> Vec<u8> {
    build_pdf(
        &[
            column_content_from(500.0, 20.0, 8, 4),
            column_content_from(470.0, 20.0, 4, 4),
            column_content_from(440.0, 20.0, 0, 4),
        ]
        .concat(),
    )
}

/// #4944: a mixed same-line row (vertical-writing content beside horizontal text) stays
/// left-to-right; only a row with vertical content and no horizontal content reads right-to-left. ~keep
fn mixed_row_pdf() -> Vec<u8> {
    let content = format!(
        "{}{}{}",
        column_content_from(100.0, 20.0, 0, 4),
        format!("BT /F2 20 Tf 150 {START_Y} Td (MID) Tj ET\n"),
        column_content_from(200.0, 20.0, 8, 4)
    );
    build_pdf(&content)
}

#[test]
fn top_to_bottom_orders_vertical_columns_by_start_and_reads_right_to_left() {
    let doc = PdfDocument::from_bytes(vertical_columns_pdf()).expect("parse vertical columns PDF");
    let spans = doc
        .extract_spans_with_reading_order(0, xberg_native_pdf::document::ReadingOrder::TopToBottom)
        .expect("ordered spans");
    let order: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(order, ["αβγδεζηθικλμ", "νξοπρς", "αβγδεζηθι"]);
}

/// #4944: the XY-cut ordering (ColumnAware) also starts a vertical column at its top/start and
/// reads columns starting on one line right-to-left. ~keep
#[test]
fn column_aware_orders_vertical_columns_by_start_and_reads_right_to_left() {
    let doc = PdfDocument::from_bytes(vertical_columns_pdf()).expect("parse vertical columns PDF");
    let spans = doc
        .extract_spans_with_reading_order(0, xberg_native_pdf::document::ReadingOrder::ColumnAware)
        .expect("ordered spans");
    let order: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(order, ["αβγδεζηθικλμ", "νξοπρς", "αβγδεζηθι"]);
}

#[test]
fn top_to_bottom_and_column_aware_keep_a_mixed_row_left_to_right() {
    for reading_order in [
        xberg_native_pdf::document::ReadingOrder::TopToBottom,
        xberg_native_pdf::document::ReadingOrder::ColumnAware,
    ] {
        let doc = PdfDocument::from_bytes(mixed_row_pdf()).expect("parse mixed row PDF");
        let spans = doc
            .extract_spans_with_reading_order(0, reading_order.clone())
            .expect("ordered spans");
        let order: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        assert_eq!(order, ["αβγδ", "MID", "ικλμ"], "reading order {reading_order:?}");
    }
}

#[test]
fn extract_text_reads_equal_height_vertical_columns_right_to_left() {
    let doc = PdfDocument::from_bytes(equal_height_vertical_columns_pdf()).expect("parse equal-height columns PDF");
    assert_eq!(doc.extract_text(0).expect("extract text"), "ικλμεζηθαβγδ");
}
