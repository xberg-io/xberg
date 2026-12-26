//! Which gap of a page is its column gutter, and the reading order beside margin notes and turned labels.

use super::*;

/// GH#1800: a two-cell-per-row sparse table sits in the left column (cell 0 at x
/// 40..65, cell 1 at x 105..130 -- columns 2-4 of the reporter's 5-column table are
/// never filled in this reproducer, which is what "sparse" means here), beside an
/// ordinary prose column starting at x 148. The table's own cell gap (65..105, 40pt)
/// is wider than the true column gutter (130..148, 18pt) -- 2.2x, the same order as
/// the reporter's measured 53-vs-21 and 37-vs-24 pages. `detect_split_x` is presumed
/// to have landed inside the table's second cell (a bimodal median artifact); PATH 1
/// must not redirect it to the table's own cell gap just because that gap is wider. ~keep
#[test]
fn redirect_prefers_the_true_gutter_over_a_wider_sparse_table_cell_gap_gh1800() {
    let mut spans = Vec::new();
    for row in 0..8 {
        let y = 500.0 - row as f32 * 8.0;
        spans.push(span_with_width(&format!("{row}"), 40.0, y, 25.0, 8.0, 8.0));
        spans.push(span_with_width(&format!("{row}00"), 105.0, y, 25.0, 8.0, 8.0));
    }
    for row in 0..8 {
        let y = 650.0 - row as f32 * 12.0;
        spans.push(span_with_width(
            "some prose text filling out this line of the right column",
            148.0,
            y,
            250.0,
            12.0,
            12.0,
        ));
    }
    let lines = corridor_fixture_lines(&spans);
    let furniture_width = CORRIDOR_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    let min_gutter = (CORRIDOR_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let corridors = page_whitespace_corridors(&spans, &lines, furniture_width, min_gutter);
    assert_eq!(
        corridors,
        vec![(65.0, 105.0), (130.0, 148.0)],
        "both the false table gap and the true gutter must be present as raw candidates"
    );

    let split_x = 115.0; // inside the table's second cell, as a bimodal median would land
    let redirected = redirect_split_out_of_content(&spans, &lines, CORRIDOR_PAGE_WIDTH, split_x);
    assert!(
        (redirected - 139.0).abs() < 1.0,
        "expected the 18pt true gutter (mid 139), got {redirected} -- \
         the 40pt table cell gap (mid 85) must not win merely for being wider"
    );
}

const LANDSCAPE_PAGE_WIDTH: f32 = 1368.0;

/// A 1368pt landscape page: two 13pt prose columns at x 29.9 and 319.3 (gutter
/// 292.5..319.3, under this page's `min_gutter`), a 55pt title set across the gutter,
/// a lone header label at x 651 (optionally written as six spans), optionally a page
/// number at x 1331, and small labels under the left column. The only whitespace
/// corridors run beside the header label.
fn landscape_title_over_gutter_spans(with_page_number: bool, label_in_six_spans: bool) -> Vec<TextSpan> {
    let top = 792.0;
    let mut spans = vec![
        span_with_width("4", 21.6, top - 768.5, 13.6, 20.0, 20.0),
        span_with_width("Carpenters", 651.0, top - 43.7, 78.0, 13.0, 13.0),
        span_with_width("25", 1331.4, top - 48.7, 16.2, 13.0, 13.0),
        span_with_width("Silver Morning", 29.9, top - 311.8, 381.4, 55.0, 55.0),
        span_with_width("Storytelling", 29.6, top - 619.8, 123.1, 14.0, 14.0),
        span_with_width("Painter", 139.2, top - 648.9, 45.4, 11.0, 11.0),
        span_with_width("Window", 126.4, top - 678.6, 44.7, 11.0, 11.0),
    ];
    if !with_page_number {
        spans.retain(|span| span.text != "25");
    }
    if label_in_six_spans {
        spans.retain(|span| span.text != "Carpenters");
        for (i, piece) in ["Ca", "rp", "en", "te", "r", "s"].into_iter().enumerate() {
            spans.push(span_with_width(
                piece,
                651.0 + i as f32 * 13.0,
                top - 43.7,
                13.0,
                13.0,
                13.0,
            ));
        }
    }
    let left_widths = [
        262.6, 250.4, 251.6, 219.8, 228.1, 251.5, 233.9, 229.4, 251.1, 243.9, 240.1, 135.4,
    ];
    let left_text = [
        "Loud ocean warm mountain the city film and",
        "careful, weather quiet season an picture",
        "road festival in dark table hand kitchen",
        "rain on wild. Beautiful at a mountain",
        "storytelling calm blue for market gold",
        "sculpture to orchard note station crew. Year",
        "lantern morning of festival page harbor,",
        "shoreline beautiful painter loud warm",
        "mountain sculpture. Bright a copper was",
        "storytelling city film road dark are river",
        "by a storytelling hand careful light",
        "shoreline it beautiful.",
    ];
    for (row, (text, width)) in left_text.into_iter().zip(left_widths).enumerate() {
        let y = top - (355.3 + row as f32 * 17.0);
        spans.push(span_with_width(text, 29.9, y, width, 13.0, 13.0));
    }
    let right_rows = [0, 1, 2, 3, 4, 5, 6, 7, 9, 10, 11, 12, 13];
    let right_widths = [
        247.7, 281.8, 258.8, 246.5, 252.2, 274.5, 233.0, 106.5, 275.7, 248.8, 239.8, 218.6, 106.8,
    ];
    let right_text = [
        "Brand weather remarkable can rhythm say",
        "festival mountain, new industrial storytelling",
        "rain we wild go studio cabin calm blue north",
        "old picture. Up festival Bread Canvas so",
        "One Sculpture gold be, Kitchen carpenters",
        "garden mountain do shoreline as two remarkable",
        "orchard festival note industrial red",
        "mountain crew sun.",
        "Carpenters sea station year metal page loud",
        "warm city film grain lantern morning painter",
        "a festival map or chalk careful, paper",
        "mountain weather, key store fog no a",
        "storytelling ocean.",
    ];
    for ((row, text), width) in right_rows.into_iter().zip(right_text).zip(right_widths) {
        let y = top - (355.3 + row as f32 * 17.0);
        spans.push(span_with_width(text, 319.3, y, width, 13.0, 13.0));
    }
    spans
}

/// The title crossing the gutter sends the split to the corridor search. The corridor
/// between the right column and the header label reads as a column boundary page-wide,
/// but only one row sits right of it. The split must stay in the gutter and the columns
/// must come out left then right. Without the page number that corridor is also the
/// widest one in reach. Writing the label as six spans must not turn it into a column.
#[test]
fn split_crossed_by_a_title_is_not_redirected_beside_a_lone_header_label() {
    for with_page_number in [true, false] {
        for label_in_six_spans in [false, true] {
            assert_title_page_keeps_its_gutter(landscape_title_over_gutter_spans(with_page_number, label_in_six_spans));
        }
    }
}

/// A single-column page whose split landed inside the body: every body line crosses it,
/// so the widened search runs, and the only corridor is the margin beside the running
/// header. That move stands even though the margin side holds one row, because leaving
/// the split inside the body reorders the page against a split that is not a gutter.
#[test]
fn split_inside_a_single_column_still_moves_to_the_margin_beside_a_running_header() {
    let page_width = 666.0;
    let mut spans = vec![
        span_with_width("78", 70.6, 840.0, 10.0, 9.0, 9.0),
        span_with_width("UE 8. Circulation - Métabolismes", 86.0, 840.0, 188.5, 9.0, 9.0),
    ];
    for row in 0..14 {
        let y = 800.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            "Traitement nécessaire pour prévenir la fonte musculaire et la lithiase",
            148.6,
            y,
            360.0,
            10.0,
            10.0,
        ));
    }
    let lines = corridor_fixture_lines(&spans);
    let furniture_width = page_width * FULL_WIDTH_FURNITURE_FRACTION;
    let split_x = 230.0;
    assert!(lines_crossing(&spans, &lines, furniture_width, split_x) >= MIN_DENSE_COLUMN_SPLIT_LINES);
    let redirected = redirect_split_out_of_content(&spans, &lines, page_width, split_x);
    assert!(
        redirected < 148.6,
        "the split must leave the body for the margin, got {redirected}"
    );
}

fn assert_title_page_keeps_its_gutter(mut spans: Vec<TextSpan>) {
    let lines = corridor_fixture_lines(&spans);
    let detected = detect_split_x(&spans, &lines, LANDSCAPE_PAGE_WIDTH).expect("a split is detected");
    assert!(
        (292.5..319.3).contains(&detected),
        "the fixture must put the split in the gutter, got {detected}"
    );
    let redirected = redirect_split_out_of_content(&spans, &lines, LANDSCAPE_PAGE_WIDTH, detected);
    assert_eq!(redirected, detected, "a corridor beside a lone label is not a gutter");

    assert!(reorder_dense_two_column_page(&mut spans, LANDSCAPE_PAGE_WIDTH));
    let order: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    let position = |text: &str| order.iter().position(|&candidate| candidate == text).unwrap();
    assert!(
        position("shoreline it beautiful.") < position("Brand weather remarkable can rhythm say"),
        "the left column must be read whole before the right one: {order:?}"
    );
}

const GH2102_PAGE_WIDTH: f32 = 595.28;
const GH2102_NOTE_RIGHT_EDGE: f32 = 125.3;
const GH2102_MAIN_X: f32 = 138.3;
const GH2102_TABLE_COLUMNS: [(f32, f32); 5] = [(155.8, 27.8), (219.5, 8.0), (294.4, 8.0), (357.9, 4.0), (413.6, 72.0)];

fn gh2102_note(index: usize, x_right: f32, top: f32) -> TextSpan {
    let width = 60.0 + ((index * 7) % 20) as f32;
    span_with_width(
        &format!("margin note line {index}"),
        x_right - width,
        top - index as f32 * 9.6,
        width,
        8.0,
        8.0,
    )
}

/// GH#2102 geometry, taken from the reporter's page: 8pt notes right-aligned to x=125.3
/// on 9.6pt leading, a 10pt main column from x=138.3 on 13pt leading (a 13pt gutter), and
/// a margin label on the same baseline as the main heading. No note line shares a
/// baseline with a main line, so no line carries spans from both columns. The spans are
/// returned in the full-page-width Y-then-X order `ColumnAware` produced for it. ~keep
fn gh2102_margin_note_page(note_count: usize, with_table: bool) -> Vec<TextSpan> {
    let mut spans = vec![
        span_with_width("margin label", 82.4, 741.6, 42.9, 8.0, 8.0),
        span_with_width("main", GH2102_MAIN_X, 741.6, 68.3, 11.0, 11.0),
        span_with_width("heading", 206.6, 741.6, 20.8, 11.0, 11.0),
        span_with_width("text", 227.4, 741.6, 106.9, 11.0, 11.0),
    ];
    spans.extend((0..note_count).map(|index| gh2102_note(index, GH2102_NOTE_RIGHT_EDGE, 732.0)));
    for row in 0..8 {
        let y = 714.9 - row as f32 * 13.0;
        spans.push(span_with_width(
            &format!("main body {row} a"),
            GH2102_MAIN_X,
            y,
            200.0,
            10.0,
            10.0,
        ));
        spans.push(span_with_width(
            &format!("main body {row} b"),
            338.3,
            y,
            175.0,
            10.0,
            10.0,
        ));
    }
    if with_table {
        for row in 0..6 {
            let y = 560.0 - row as f32 * 21.0;
            for (column, &(x, width)) in GH2102_TABLE_COLUMNS.iter().enumerate() {
                spans.push(span_with_width(&format!("t{row}c{column}"), x, y, width, 8.0, 8.0));
            }
        }
    }
    spans.sort_by(|a, b| {
        b.bbox
            .y
            .total_cmp(&a.bbox.y)
            .then_with(|| a.bbox.x.total_cmp(&b.bbox.x))
    });
    spans
}

fn gh2102_expected_column_major(note_count: usize, with_table: bool) -> Vec<String> {
    let mut expected = vec!["margin label".to_string()];
    expected.extend((0..note_count).map(|index| format!("margin note line {index}")));
    expected.extend(["main", "heading", "text"].map(String::from));
    for row in 0..8 {
        expected.push(format!("main body {row} a"));
        expected.push(format!("main body {row} b"));
    }
    if with_table {
        for row in 0..6 {
            expected.extend((0..GH2102_TABLE_COLUMNS.len()).map(|column| format!("t{row}c{column}")));
        }
    }
    expected
}

fn gh2102_corridor_count(spans: &[TextSpan], lines: &[SpanLine]) -> usize {
    let min_gutter = (GH2102_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let furniture_width = GH2102_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    page_whitespace_corridors(spans, lines, furniture_width, min_gutter).len()
}

#[test]
fn margin_notes_on_their_own_leading_reorder_before_the_main_column_gh2102() {
    let mut spans = gh2102_margin_note_page(12, false);

    assert!(reorder_dense_two_column_page(&mut spans, GH2102_PAGE_WIDTH));

    let expected = gh2102_expected_column_major(12, false);
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "the margin label and its notes must be read whole before the main heading"
    );
}

#[test]
fn margin_notes_beside_a_table_reorder_before_the_main_column_gh2102() {
    let mut spans = gh2102_margin_note_page(12, true);

    assert!(reorder_dense_two_column_page(&mut spans, GH2102_PAGE_WIDTH));

    let expected = gh2102_expected_column_major(12, true);
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "the table's own grid must not be what decides whether the notes are separated"
    );
}

#[test]
fn a_few_notes_beside_the_main_text_are_not_a_gutter_gh2102() {
    let spans = gh2102_margin_note_page(MIN_DENSE_COLUMN_SPANS_PER_SIDE - 2, false);
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    assert_eq!(
        gh2102_corridor_count(&spans, &lines),
        1,
        "the fixture must still present the corridor, or this test would pass for the wrong reason"
    );

    assert_eq!(detect_split_x(&spans, &lines, GH2102_PAGE_WIDTH), None);
}

#[test]
fn two_whitespace_corridors_are_not_one_gutter_gh2102() {
    let mut spans = gh2102_margin_note_page(12, false);
    spans.retain(|span| !span.text.starts_with("main body"));
    for row in 0..8 {
        let y = 714.9 - row as f32 * 13.0;
        spans.push(span_with_width(
            &format!("main body {row} a"),
            GH2102_MAIN_X,
            y,
            160.0,
            10.0,
            10.0,
        ));
        spans.push(span_with_width(
            &format!("main body {row} b"),
            298.3,
            y,
            172.0,
            10.0,
            10.0,
        ));
    }
    spans.extend((0..12).map(|index| gh2102_note(index, 565.0, 731.0)));
    spans.sort_by(|a, b| {
        b.bbox
            .y
            .total_cmp(&a.bbox.y)
            .then_with(|| a.bbox.x.total_cmp(&b.bbox.x))
    });
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    assert_eq!(
        gh2102_corridor_count(&spans, &lines),
        2,
        "the fixture must present two corridors, or this test would pass for the wrong reason"
    );

    assert_eq!(detect_split_x(&spans, &lines, GH2102_PAGE_WIDTH), None);
}

const GH2109_NOTE_COUNT: usize = 12;
const GH2109_BODY_ROWS: usize = 10;
const GH2109_BODY_WIDTH: f32 = 375.0;
const GH2109_NOTE_WIDTH: f32 = 70.0;
const GH2109_GUTTER: f32 = 13.0;

/// GH#2109 geometry, taken from the reporter's page: a justified 10pt main column of one
/// 375pt span per line (wider than `FULL_WIDTH_FURNITURE_FRACTION` of the page) at `body_x`,
/// and 8pt notes at `note_x` on their own leading. No note line shares a baseline with a
/// body line. Spans are in the Y-then-X order `ColumnAware` produced. ~keep
fn gh2109_justified_body_with_notes(body_x: f32, note_x: f32) -> Vec<TextSpan> {
    let mut spans: Vec<TextSpan> = (0..GH2109_BODY_ROWS)
        .map(|row| {
            span_with_width(
                &gh2109_body_text(row),
                body_x,
                741.9 - row as f32 * 13.0,
                GH2109_BODY_WIDTH,
                10.0,
                10.0,
            )
        })
        .collect();
    spans.extend((0..GH2109_NOTE_COUNT).map(|index| {
        span_with_width(
            &format!("note line {index}"),
            note_x,
            741.6 - index as f32 * 9.6,
            GH2109_NOTE_WIDTH,
            8.0,
            8.0,
        )
    }));
    spans.sort_by(|a, b| {
        b.bbox
            .y
            .total_cmp(&a.bbox.y)
            .then_with(|| a.bbox.x.total_cmp(&b.bbox.x))
    });
    spans
}

fn gh2109_body_text(row: usize) -> String {
    format!("body line {row} {}", "justified running text ".repeat(3))
}

fn gh2109_expected(notes_first: bool) -> Vec<String> {
    let body = (0..GH2109_BODY_ROWS).map(gh2109_body_text);
    let notes = (0..GH2109_NOTE_COUNT).map(|index| format!("note line {index}"));
    if notes_first {
        notes.chain(body).collect()
    } else {
        body.chain(notes).collect()
    }
}

fn assert_reordered(mut spans: Vec<TextSpan>, notes_first: bool) {
    assert!(reorder_dense_two_column_page(&mut spans, GH2102_PAGE_WIDTH));
    let expected = gh2109_expected(notes_first);
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
    );
}

#[test]
fn right_margin_notes_are_read_after_a_justified_main_column_gh2109() {
    let spans = gh2109_justified_body_with_notes(82.0, 82.0 + GH2109_BODY_WIDTH + GH2109_GUTTER);
    assert_reordered(spans, false);
}

#[test]
fn left_margin_notes_are_read_before_a_justified_main_column_gh2109() {
    let spans = gh2109_justified_body_with_notes(82.0 + GH2109_NOTE_WIDTH + GH2109_GUTTER, 82.0);
    assert_reordered(spans, true);
}
/// #4928: a sideways line standing in the gutter between two columns is not a row of
/// either column. Its painted box places it before columns that start above it and after
/// columns that end below it, and neither column is cut around its lower end.
#[test]
fn dense_two_column_page_holds_a_sideways_gutter_line_out_of_both_columns() {
    let rows = |column: &str, x: f32| -> Vec<TextSpan> {
        (0..10)
            .map(|row| {
                span_with_width(
                    &format!("{column} column body line number {row} here"),
                    x,
                    700.0 - 12.0 * row as f32,
                    190.0,
                    9.0,
                    9.0,
                )
            })
            .collect()
    };
    for (y, rotation) in [(732.0, -90.0), (630.0, 90.0)] {
        let mut spans = rows("left", 72.0);
        spans.extend(rows("right", 290.0));
        let mut line = span_with_width("ARCHIVE COPY 0007", 270.0, y, 80.0, 8.0, 8.0);
        line.rotation_degrees = rotation;
        spans.push(line);
        let expected_columns: Vec<String> = rows("left", 0.0)
            .into_iter()
            .map(|span| span.text)
            .chain(rows("right", 0.0).into_iter().map(|span| span.text))
            .collect();

        assert!(reorder_dense_two_column_page(&mut spans, 612.0));
        let texts: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();
        let line_positions: Vec<usize> = texts
            .iter()
            .enumerate()
            .filter(|(_, text)| text.as_str() == "ARCHIVE COPY 0007")
            .map(|(index, _)| index)
            .collect();
        assert_eq!(line_positions.len(), 1, "line must print once: {texts:?}");
        assert!(
            line_positions[0] == 0 || line_positions[0] == texts.len() - 1,
            "{rotation} degree line must print before or after both columns, got {line_positions:?}: {texts:?}"
        );
        let columns: Vec<String> = texts.into_iter().filter(|text| text != "ARCHIVE COPY 0007").collect();
        assert_eq!(
            columns, expected_columns,
            "{rotation} degree line split a column: {columns:?}"
        );
    }
}

/// #4927: a rotated label inside a column keeps the reading position of its run baseline,
/// not the lower edge of its painted page-space box.
#[test]
fn dense_two_column_page_orders_a_rotated_label_by_its_run_baseline() {
    let mut spans = Vec::new();
    for row in 0..10 {
        let y = 700.0 - 12.0 * row as f32;
        spans.push(span_with_width(
            &format!("left column body line number {row} here"),
            72.0,
            y,
            190.0,
            9.0,
            9.0,
        ));
        spans.push(span_with_width(
            &format!("right column body line number {row} here"),
            290.0,
            y,
            190.0,
            9.0,
            9.0,
        ));
    }
    let mut label = span_with_width("sideways figure label", 300.0, 670.0, 80.0, 8.0, 8.0);
    label.rotation_degrees = -90.0;
    spans.push(label);

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));
    let right_rows: Vec<&str> = spans
        .iter()
        .map(|span| span.text.as_str())
        .filter(|text| text.starts_with("right column"))
        .collect();
    let label_position = spans
        .iter()
        .position(|span| span.text == "sideways figure label")
        .expect("rotated label kept");
    let row_676 = spans
        .iter()
        .position(|span| span.text == "right column body line number 2 here")
        .expect("right row at y 676");
    let row_664 = spans
        .iter()
        .position(|span| span.text == "right column body line number 3 here")
        .expect("right row at y 664");
    assert_eq!(right_rows.len(), 10);
    assert!(
        row_676 < label_position && label_position < row_664,
        "rotated label must sit at its run baseline y=670 between right rows 676 and 664: {row_676}, {label_position}, {row_664}"
    );
}

/// #4928: full-width titles and footers are bands, not column extents. They must not close
/// the gutter around a sideways line standing inside it.
#[test]
fn dense_two_column_page_holds_a_gutter_line_out_under_full_width_bands() {
    let mut spans = vec![span_with_width(
        "FULL WIDTH TITLE ACROSS BOTH COLUMNS",
        100.0,
        760.0,
        400.0,
        14.0,
        14.0,
    )];
    for row in 0..10 {
        let y = 700.0 - 12.0 * row as f32;
        spans.push(span_with_width(
            &format!("left column body line number {row} here"),
            50.0,
            y,
            150.0,
            9.0,
            9.0,
        ));
        spans.push(span_with_width(
            &format!("right column body line number {row} here"),
            300.0,
            y,
            150.0,
            9.0,
            9.0,
        ));
    }
    spans.push(span_with_width(
        "FULL WIDTH FOOTER ACROSS BOTH COLUMNS",
        120.0,
        560.0,
        420.0,
        10.0,
        10.0,
    ));
    let mut line = span_with_width("ARCHIVE COPY 0007", 230.0, 732.0, 80.0, 8.0, 8.0);
    line.rotation_degrees = -90.0;
    spans.push(line);

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));
    let expected: Vec<String> = ["ARCHIVE COPY 0007", "FULL WIDTH TITLE ACROSS BOTH COLUMNS"]
        .into_iter()
        .map(str::to_string)
        .chain((0..10).map(|row| format!("left column body line number {row} here")))
        .chain((0..10).map(|row| format!("right column body line number {row} here")))
        .chain(["FULL WIDTH FOOTER ACROSS BOTH COLUMNS".to_string()])
        .collect();
    let actual: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();
    assert_eq!(
        actual, expected,
        "sideways gutter line must print outside both columns and their full-width bands"
    );
}

/// A sideways label inside one column whose flattened advance crosses the gutter keeps its
/// place in that column: band boundaries and split voting read its painted page-space box.
#[test]
fn dense_two_column_page_keeps_a_sideways_label_inside_its_column_near_the_gutter() {
    for (x, rotation) in [(200.0_f32, -90.0_f32), (208.0_f32, 90.0_f32)] {
        let mut spans = Vec::new();
        for row in 0..10 {
            let y = 700.0 - 12.0 * row as f32;
            spans.push(span_with_width(
                &format!("left column body line number {row} here"),
                72.0,
                y,
                160.0,
                9.0,
                9.0,
            ));
            spans.push(span_with_width(
                &format!("right column body line number {row} here"),
                300.0,
                y,
                190.0,
                9.0,
                9.0,
            ));
        }
        let mut label = span_with_width("sideways figure label", x, 688.0, 80.0, 8.0, 8.0);
        label.rotation_degrees = rotation;
        spans.push(label);

        assert!(
            reorder_dense_two_column_page(&mut spans, 612.0),
            "{rotation} degree label page still reorders"
        );
        let expected: Vec<String> = [
            "left column body line number 0 here".to_string(),
            "left column body line number 1 here".to_string(),
            "sideways figure label".to_string(),
        ]
        .into_iter()
        .chain((2..10).map(|row| format!("left column body line number {row} here")))
        .chain((0..10).map(|row| format!("right column body line number {row} here")))
        .collect();
        let actual: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();
        assert_eq!(
            actual, expected,
            "{rotation} degree label split its column instead of staying between rows at its run baseline"
        );
    }
}

/// Full-width rows are the gutter evidence when rotated labels are present, including
/// sideways (+/-90 degree) runs, so narrow label rows cannot vote a spurious split.
#[test]
fn detect_split_x_prefers_full_width_rows_with_a_sideways_label() {
    for rotation in [-90.0_f32, 90.0_f32] {
        let mut spans = Vec::new();
        for row in 0..6 {
            let y = 700.0 - 12.0 * row as f32;
            spans.push(span_with_width(
                &format!("left column body row {row}"),
                72.0,
                y,
                160.0,
                10.0,
                10.0,
            ));
            spans.push(span_with_width(
                &format!("right column body row {row}"),
                268.0,
                y,
                170.0,
                10.0,
                10.0,
            ));
        }
        for row in 0..6 {
            let y = 600.0 - 12.0 * row as f32;
            spans.push(span_with_width("label a", 72.0, y, 48.0, 9.0, 9.0));
            spans.push(span_with_width("label b", 150.0, y, 70.0, 9.0, 9.0));
        }
        let mut sideways = span_with_width("sideways label", 250.0, 500.0, 80.0, 8.0, 8.0);
        sideways.rotation_degrees = rotation;
        spans.push(sideways);
        let order = spans_sorted_top_to_bottom(&spans);
        let lines = group_into_lines(&spans, &order);

        let split = detect_split_x(&spans, &lines, 612.0).expect("full-width rows vote a gutter");
        assert!(
            (split - 250.0).abs() < 0.01,
            "{rotation} degree label let narrow rows move the split to {split}"
        );
    }
}

/// The gutter midpoint for held-out sideways runs measures every upright span from its
/// reading-order start, so a vertical-writing span's lower stored edge cannot invert the
/// leading/trailing placement.
#[test]
fn place_separate_rotated_spans_measures_midpoint_from_vertical_span_starts() {
    let spans = vec![
        span_with_width("left row 0", 50.0, 700.0, 100.0, 10.0, 10.0),
        span_with_width("right row 0", 300.0, 700.0, 100.0, 10.0, 10.0),
        span_with_width("left row 1", 50.0, 600.0, 100.0, 10.0, 10.0),
        span_with_width("right row 1", 300.0, 600.0, 100.0, 10.0, 10.0),
        TextSpan {
            text: "vertical column".to_string(),
            wmode: 1,
            ..span_with_width("vertical column", 50.0, 50.0, 100.0, 550.0, 10.0)
        },
        {
            let mut line = span_with_width("GUTTER NOTE", 240.0, 524.0, 40.0, 8.0, 8.0);
            line.rotation_degrees = -90.0;
            line
        },
    ];

    assert_eq!(
        place_separate_rotated_spans(&spans, vec![0, 1, 2, 3, 4], vec![5], 250.0),
        vec![0, 1, 2, 3, 4, 5],
        "gutter run below the midpoint measured from reading-order starts reads after the columns"
    );
}
