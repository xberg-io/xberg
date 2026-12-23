use super::super::*;
use super::common::*;

/// #4928: sideways lines at the top-down and bottom-up positions in a gutter stay outside both
/// columns in the native column-major band pass too.
#[test]
fn column_major_band_reorder_keeps_a_sideways_gutter_line_outside_the_columns() {
    for (y, rotation) in [(732.0, -90.0), (630.0, 90.0)] {
        let mut spans = Vec::new();
        for i in 0..10 {
            let y_row = 700.0 - 12.0 * i as f32;
            spans.push(make_test_span(&format!("left column row {i}"), 50.0, y_row, 150.0, 9.0));
            spans.push(make_test_span(
                &format!("right column row {i}"),
                300.0,
                y_row,
                150.0,
                9.0,
            ));
        }
        let mut turned = make_test_span("ARCHIVE COPY 0007", 270.0, y, 80.0, 8.0);
        turned.rotation_degrees = rotation;
        spans.push(turned);

        PdfDocument::reorder_column_major_with_bands(&mut spans, 250.0);

        let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
        let position = texts
            .iter()
            .position(|text| *text == "ARCHIVE COPY 0007")
            .expect("turned line kept");
        assert!(
            position == 0 || position == texts.len() - 1,
            "{rotation} degree line must print before or after both columns, got {position}: {texts:?}"
        );
        let expected: Vec<String> = (0..10)
            .map(|i| format!("left column row {i}"))
            .chain((0..10).map(|i| format!("right column row {i}")))
            .collect();
        let columns: Vec<String> = texts
            .into_iter()
            .filter(|text| *text != "ARCHIVE COPY 0007")
            .map(str::to_string)
            .collect();
        assert_eq!(columns, expected, "{rotation} degree line split a column");
    }
}

/// Full-width upright bands (a title and footer crossing the gutter) are not column members:
/// they must not widen either column extent across the gutter and stop a sideways gutter line
/// from being held out of both columns.
#[test]
fn column_major_band_reorder_keeps_a_gutter_line_held_out_under_full_width_bands() {
    let mut spans = Vec::new();
    spans.push(make_test_span(
        "FULL WIDTH TITLE ACROSS BOTH COLUMNS",
        100.0,
        760.0,
        400.0,
        14.0,
    ));
    for i in 0..10 {
        let y = 700.0 - 12.0 * i as f32;
        spans.push(make_test_span(&format!("left column row {i}"), 50.0, y, 150.0, 9.0));
        spans.push(make_test_span(&format!("right column row {i}"), 300.0, y, 150.0, 9.0));
    }
    spans.push(make_test_span(
        "FULL WIDTH FOOTER ACROSS BOTH COLUMNS",
        120.0,
        560.0,
        420.0,
        10.0,
    ));
    let mut turned = make_test_span("ARCHIVE COPY 0007", 230.0, 732.0, 80.0, 8.0);
    turned.rotation_degrees = -90.0;
    spans.push(turned);

    PdfDocument::reorder_column_major_with_bands(&mut spans, 250.0);

    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    let expected: Vec<String> = ["ARCHIVE COPY 0007", "FULL WIDTH TITLE ACROSS BOTH COLUMNS"]
        .into_iter()
        .map(str::to_string)
        .chain((0..10).map(|i| format!("left column row {i}")))
        .chain((0..10).map(|i| format!("right column row {i}")))
        .chain(["FULL WIDTH FOOTER ACROSS BOTH COLUMNS".to_string()])
        .collect();
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_eq!(
        texts, expected,
        "sideways gutter line must stay outside both columns and their full-width bands"
    );
}

/// A sideways label standing inside one column keeps its place in that column even when its
/// flattened advance crosses the gutter; band segmentation measures its painted box.
#[test]
fn column_major_band_reorder_keeps_a_sideways_label_inside_its_column() {
    let mut spans = Vec::new();
    for i in 0..10 {
        let y = 700.0 - 12.0 * i as f32;
        spans.push(make_test_span(&format!("left column row {i}"), 50.0, y, 150.0, 9.0));
        spans.push(make_test_span(&format!("right column row {i}"), 300.0, y, 150.0, 9.0));
    }
    let mut label = make_test_span("SIDEWAYS LABEL", 180.0, 688.0, 80.0, 8.0);
    label.rotation_degrees = -90.0;
    spans.push(label);

    PdfDocument::reorder_column_major_with_bands(&mut spans, 250.0);

    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    let expected: Vec<String> = [
        "left column row 0".to_string(),
        "left column row 1".to_string(),
        "SIDEWAYS LABEL".to_string(),
    ]
    .into_iter()
    .chain((2..10).map(|i| format!("left column row {i}")))
    .chain((0..10).map(|i| format!("right column row {i}")))
    .collect();
    let expected: Vec<&str> = expected.iter().map(String::as_str).collect();
    assert_eq!(
        texts, expected,
        "sideways label belongs between the left rows at its run baseline, not in a column boundary"
    );
}

/// A vertical-writing span starts at the top of its column box (`reading_order_y`), not at its
/// lower stored edge: the leading/trailing midpoint for held-out sideways runs uses the start.
#[test]
fn column_major_band_reorder_places_gutter_line_from_vertical_span_starts() {
    let mut spans = Vec::new();
    for i in 0..10 {
        let y = 700.0 - 12.0 * i as f32;
        spans.push(make_test_span(&format!("left column row {i}"), 50.0, y, 150.0, 9.0));
        spans.push(make_test_span(&format!("right column row {i}"), 300.0, y, 150.0, 9.0));
    }
    let mut vertical = make_test_span("vertical column", 50.0, 50.0, 50.0, 10.0);
    vertical.bbox.height = 642.0;
    vertical.wmode = 1;
    spans.push(vertical);
    let mut turned = make_test_span("ARCHIVE COPY 0007", 230.0, 544.0, 80.0, 8.0);
    turned.rotation_degrees = -90.0;
    spans.push(turned);

    PdfDocument::reorder_column_major_with_bands(&mut spans, 250.0);

    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(
        texts.iter().position(|&text| text == "ARCHIVE COPY 0007"),
        Some(texts.len() - 1),
        "sideways run below the vertical span's start midpoint reads after the columns: {texts:?}"
    );
}
