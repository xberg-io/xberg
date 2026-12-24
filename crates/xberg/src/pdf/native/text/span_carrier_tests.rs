#[cfg(not(feature = "ocr"))]
use super::tests::build_paged_text_pdf;
use super::*;

// OCR tests already install a global allocation observer. ~keep
#[cfg(not(feature = "ocr"))]
#[path = "span_carrier_tests/allocations.rs"]
mod allocations;

#[path = "span_carrier_tests/behavior.rs"]
mod behavior;

#[cfg(not(feature = "ocr"))]
#[test]
fn should_avoid_materializing_unused_character_records_in_the_core_span_carrier() {
    let bytes = build_paged_text_pdf(1, 24);
    let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).unwrap();
    let excluded = xberg_native_pdf::optional_content::ExcludedLayers::new();
    for _ in 0..2 {
        page_text_with_options_excluding_layers(&document, 0, &excluded).unwrap();
        document
            .extract_spans_with_reading_order(0, ReadingOrder::ColumnAware)
            .unwrap();
    }
    let legacy = document
        .extract_page_text_with_options(0, ReadingOrder::ColumnAware)
        .unwrap();
    let glyphs = legacy.chars.len();
    assert!(
        glyphs > 1000,
        "real source glyphs must exercise per-character allocation"
    );
    let (_, span_bytes) = allocations::measured(|| {
        document
            .extract_spans_with_reading_order(0, ReadingOrder::ColumnAware)
            .unwrap()
    });
    let (page, carrier_bytes) =
        allocations::measured(|| page_text_with_options_excluding_layers(&document, 0, &excluded).unwrap());
    assert_eq!(
        serde_json::to_value(&page.spans).unwrap(),
        serde_json::to_value(&legacy.spans).unwrap()
    );
    println!("CUMULATIVE_ALLOCATION glyphs={glyphs} spans={span_bytes} carrier={carrier_bytes}");
    let character_storage = glyphs * std::mem::size_of::<xberg_native_pdf::layout::TextChar>();
    assert!(
        carrier_bytes.saturating_sub(span_bytes) < character_storage / 2,
        "unused derived characters cost {character_storage} bytes: spans={span_bytes}, carrier={carrier_bytes}, glyphs={glyphs}"
    );
}

#[cfg(test)]
mod corpus_word_loss_tests {
    use super::*;
    use xberg_native_pdf::geometry::Rect;

    fn loss_span(text: &str, x: f32, y: f32, width: f32, height: f32, font_size: f32) -> TextSpan {
        TextSpan {
            text: text.to_string(),
            bbox: Rect { x, y, width, height },
            font_size,
            ..TextSpan::default()
        }
    }

    #[test]
    fn fragmentation_detection_keeps_a_script_sized_run_far_from_its_like() {
        let mut spans = Vec::new();
        for row in 0..MIN_DISORDER_COUNT {
            let y = 200.0 - row as f32 * 60.0;
            spans.push(loss_span("abc", 400.0, y + 20.0, 10.0, 14.6, 14.6));
            spans.push(loss_span("x", 186.0, y, 5.0, 87.58, 87.58));
        }
        assert!(
            is_fragmented_span_list(&spans),
            "a huge run far from a small run is not a script pair and must not hide glyph disorder"
        );
    }

    #[test]
    fn fragmentation_detection_ignores_a_script_beside_its_base() {
        let mut spans = Vec::new();
        for row in 0..MIN_DISORDER_COUNT {
            let y = 200.0 - row as f32 * 60.0;
            spans.push(loss_span("abc", 199.0, y + 20.0, 10.0, 14.6, 14.6));
            spans.push(loss_span("x", 180.0, y, 5.0, 87.58, 87.58));
        }
        assert!(
            !is_fragmented_span_list(&spans),
            "a script beside its base is not glyph fragmentation"
        );
    }

    /// A sideways span sharing a y with upright spaces is not a run on that horizontal line; its
    /// painted box must not open a gutter vote between it and the spaces.
    #[test]
    fn detect_split_x_ignores_a_sideways_span_sharing_a_line_with_a_space() {
        let mut spans = Vec::new();
        for row in 0..MIN_DENSE_COLUMN_SPLIT_LINES {
            let y = 700.0 - 12.0 * row as f32;
            spans.push(loss_span("left column body row", 72.0, y, 120.0, 10.0, 10.0));
            spans.push(loss_span("right column body row", 230.0, y, 100.0, 10.0, 10.0));
        }
        for row in 0..8 {
            let y = 600.0 - 12.0 * row as f32;
            let mut label = loss_span("sideways", 100.0, y, 80.0, 8.0, 8.0);
            label.rotation_degrees = 90.0;
            spans.push(label);
            spans.push(loss_span(" ", 250.0, y, 2.0, 8.0, 8.0));
        }
        let order = spans_sorted_top_to_bottom(&spans);
        let lines = group_into_lines(&spans, &order);

        let split = detect_split_x(&spans, &lines, 612.0).expect("the paired rows vote a gutter");
        assert!(
            (split - 211.0).abs() < 0.5,
            "sideways spans sharing a horizontal line moved the split to {split}"
        );
    }

    #[test]
    fn sideways_spans_are_not_furniture_gap_or_column_evidence() {
        let spans = vec![
            loss_span("left", 72.0, 700.0, 120.0, 10.0, 10.0),
            loss_span("right", 230.0, 700.0, 100.0, 10.0, 10.0),
            {
                let mut sideways = loss_span("sideways", 500.0, 700.0, 200.0, 8.0, 8.0);
                sideways.rotation_degrees = 90.0;
                sideways
            },
        ];
        let line = vec![0, 1, 2];
        assert!(!line_has_width_furniture(&spans, &line, 180.0));
        assert!(!line_has_internal_gap_at(&spans, &line, 20.0, 400.0));
        let rows = vec![line; MIN_DENSE_COLUMN_SPLIT_LINES];
        let columns = strong_column_edges(&spans, &rows);
        assert!(columns.iter().all(|&edge| (edge - 500.0).abs() > 1.0));
    }

}
