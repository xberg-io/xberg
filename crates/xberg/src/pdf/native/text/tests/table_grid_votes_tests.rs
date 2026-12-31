//! GH#1742: the gutter of a two-column page that also holds a table, whose rows must not vote for it.

use super::*;

/// GH#1742 (reproducer p1 shape): six paired prose rows carry the page's real
/// gutter evidence (left column ends at 288, right column starts at 307), then a
/// 5-column table -- own, denser leading, last column narrow -- fills the rest of
/// the left column, and a single centred page number sits in the gutter near the
/// foot of the page. Before the fix, the table's 10 rows each vote once for their
/// own widest *internal* cell gap (deep inside the table, nowhere near the real
/// gutter), outvoting the 6 genuine gutter lines and landing the median at 76.0 --
/// measured directly in `detect_split_x_ignores_table_grid_row_votes_gh1742` below.
fn gh1742_two_column_page_with_lower_table_and_page_number() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..MIN_DENSE_COLUMN_SPLIT_LINES {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("left column body text for row {row}"),
            GH1742_LEFT_X,
            y,
            GH1742_LEFT_WIDTH,
            11.0,
            11.0,
        ));
        spans.push(span_with_width(
            &format!("right column body text for row {row}"),
            GH1742_RIGHT_X,
            y,
            GH1742_RIGHT_WIDTH,
            11.0,
            11.0,
        ));
    }
    let table_top = 900.0 - MIN_DENSE_COLUMN_SPLIT_LINES as f32 * 14.0 - 6.0;
    for row in 0..GH1742_TABLE_ROWS {
        let y = table_top - row as f32 * GH1742_TABLE_ROW_HEIGHT;
        for (column, &(x, width)) in GH1742_TABLE_COLUMNS.iter().enumerate() {
            spans.push(span_with_width(&format!("c{column}"), x, y, width, 6.5, 6.5));
        }
    }
    let page_number_width = 4.5;
    let page_number_x = GH1742_TRUE_GUTTER_MID_X - page_number_width / 2.0;
    spans.push(span_with_width("6", page_number_x, 40.0, page_number_width, 8.0, 8.0));
    spans
}

/// GH#1742: `detect_split_x`'s median must survive a table's own internal-gap
/// votes and land in the true gutter. Measured on this fixture pre-fix: the
/// table's 10 rows each contribute one vote for their widest internal cell gap
/// (76.0, between the table's first two columns), outvoting the 6 real gutter
/// votes (297.5) and landing the median at 76.0 -- deep inside the left column.
#[test]
fn detect_split_x_ignores_table_grid_row_votes_gh1742() {
    let spans = gh1742_two_column_page_with_lower_table_and_page_number();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    let detected =
        detect_split_x(&spans, &lines, GH1742_PAGE_WIDTH).expect("six paired prose rows meet the quorum on their own");
    assert!(
        (detected - GH1742_TRUE_GUTTER_MID_X).abs() < 0.5,
        "the table's grid rows must not pollute the vote; expected the true gutter \
         at {GH1742_TRUE_GUTTER_MID_X}, got {detected}"
    );
}

/// GH#1742 end to end (reproducer p1 shape): the page must reorder column-major --
/// the whole left column (prose then table, in their existing top-to-bottom order)
/// followed by the whole right column, with the page number left as its own
/// trailing boundary line. Before the fix, the polluted vote (76.0) lands inside
/// both the left prose spans and one of the table's own columns, every line
/// becomes a single-line boundary band, no band ever reorders, and the page is
/// left exactly as extracted -- interleaved left/right rows, exactly the reported
/// defect. Measured directly against unmodified code: `reorder_dense_two_column_page`
/// returns `false` and every span keeps its original (interleaved) position.
#[test]
fn dense_two_column_page_with_lower_table_and_page_number_reorders_by_column_gh1742() {
    let mut spans = gh1742_two_column_page_with_lower_table_and_page_number();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_PAGE_WIDTH),
        "a two-column page with a table in the lower half of one column and a \
         page number in the gutter must still be reordered"
    );

    let mut expected: Vec<String> = (0..MIN_DENSE_COLUMN_SPLIT_LINES)
        .map(|row| format!("left column body text for row {row}"))
        .collect();
    for _row in 0..GH1742_TABLE_ROWS {
        expected.extend((0..GH1742_TABLE_COLUMNS.len()).map(|column| format!("c{column}")));
    }
    expected.extend((0..MIN_DENSE_COLUMN_SPLIT_LINES).map(|row| format!("right column body text for row {row}")));
    expected.push("6".to_string());

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "left column (prose then table) must precede the right column, with the \
         page number trailing as its own boundary line"
    );
}

const GH1742_P6_TABLE_ROWS: usize = 8;
const GH1742_P6_TABLE_COLUMNS: [(f32, f32); 4] = [(38.0, 30.0), (84.0, 30.0), (130.0, 30.0), (176.0, 30.0)];
// The table's fifth column starts just inside the left column and straddles the
// gutter, matching the reporter's own measurement of a numeric column that begins
// in-column and runs past the true split. ~keep
const GH1742_P6_STRADDLE_COLUMN_X: f32 = 283.0;
const GH1742_P6_STRADDLE_COLUMN_WIDTH: f32 = 32.0;

/// GH#1742 (reproducer p6 shape): a full-width table sits above two ordinary prose
/// columns; the table's fifth column starts inside the left column and straddles
/// the true gutter. Before the fix, `aligned_hanging_label_left_edge` read that
/// numeric column as a stack of hanging clause numbers and snapped the split from
/// the true gutter into the table's own fourth-column gap; `detect_split_x` was
/// separately polluted by the table's own multi-column internal gaps. Fixing the
/// vote (`line_has_grid_row_gaps` in both `detect_split_x` and
/// `aligned_hanging_label_left_edge`) removes both failure paths at once: the table
/// rows never enter the vote, so the median comes only from the six real gutter
/// lines below, and the same exclusion removes the straddling column from the
/// snap's candidate pool. Every table row still straddles the (correct) split, so
/// each stays a single boundary line in its own top-to-bottom, left-to-right
/// order -- "table, then prose", matching the reporter's own expected output.
fn gh1742_full_width_table_above_two_column_prose() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..GH1742_P6_TABLE_ROWS {
        let y = 950.0 - row as f32 * 9.0;
        for (column, &(x, width)) in GH1742_P6_TABLE_COLUMNS.iter().enumerate() {
            spans.push(span_with_width(&format!("c{column}"), x, y, width, 6.5, 6.5));
        }
        spans.push(span_with_width(
            "269,533",
            GH1742_P6_STRADDLE_COLUMN_X,
            y,
            GH1742_P6_STRADDLE_COLUMN_WIDTH,
            6.5,
            6.5,
        ));
    }
    let prose_top = 950.0 - GH1742_P6_TABLE_ROWS as f32 * 9.0 - 20.0;
    for row in 0..MIN_DENSE_COLUMN_SPLIT_LINES {
        let y = prose_top - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("left column body text for row {row}"),
            GH1742_LEFT_X,
            y,
            GH1742_LEFT_WIDTH,
            11.0,
            11.0,
        ));
        spans.push(span_with_width(
            &format!("right column body text for row {row}"),
            GH1742_RIGHT_X,
            y,
            GH1742_RIGHT_WIDTH,
            11.0,
            11.0,
        ));
    }
    spans
}

#[test]
fn detect_split_x_ignores_full_width_table_grid_row_votes_gh1742() {
    let spans = gh1742_full_width_table_above_two_column_prose();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    let detected =
        detect_split_x(&spans, &lines, GH1742_PAGE_WIDTH).expect("six paired prose rows meet the quorum on their own");
    assert!(
        (detected - GH1742_TRUE_GUTTER_MID_X).abs() < 0.5,
        "the full-width table's grid rows must not pollute the vote; expected the \
         true gutter at {GH1742_TRUE_GUTTER_MID_X}, got {detected}"
    );

    let snapped = snap_split_left_of_hanging_labels(&spans, &lines, GH1742_PAGE_WIDTH, detected);
    assert_eq!(
        snapped, detected,
        "the straddling numeric column must not be read as a hanging-label stack"
    );
}

#[test]
fn dense_two_column_page_with_full_width_table_above_reorders_table_then_prose_gh1742() {
    let mut spans = gh1742_full_width_table_above_two_column_prose();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_PAGE_WIDTH),
        "a full-width table above a two-column prose body must still be reordered"
    );

    let mut expected = Vec::new();
    for _row in 0..GH1742_P6_TABLE_ROWS {
        expected.extend((0..GH1742_P6_TABLE_COLUMNS.len()).map(|column| format!("c{column}")));
        expected.push("269,533".to_string());
    }
    expected.extend((0..MIN_DENSE_COLUMN_SPLIT_LINES).map(|row| format!("left column body text for row {row}")));
    expected.extend((0..MIN_DENSE_COLUMN_SPLIT_LINES).map(|row| format!("right column body text for row {row}")));

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "the table must stay in its own row order, followed by the reordered \
         left-then-right prose columns"
    );
}

const GH1742_P4_NORMAL_ROWS: usize = 10;
const GH1742_P4_COLLAPSED_ROWS: usize = 6;
// Three columns, wide last column -- only two internal gaps per row, below
// `MIN_GRID_ROW_GAP_COUNT`, so fix #1 alone does not remove these rows from the
// vote. Left column occupies the full page height; the right column is ordinary
// prose on its own (unrelated) leading, never sharing a baseline with the table.
// Positioned so the (wrong) per-row vote sits within `MAX_REDIRECT_DISTANCE_FRACTION`
// of the true gutter -- otherwise the pre-existing GH#1603 distance cap discards
// any candidate the widened search finds, independent of fix #3. ~keep
const GH1742_P4_TABLE_COLUMNS: [(f32, f32); 3] = [(38.0, 147.0), (200.0, 30.0), (245.0, 45.0)];
const GH1742_P4_TABLE_ROW_HEIGHT: f32 = 9.0;
// A deliberately offset leading (not a multiple of the table's or prose's own row
// height) so no table row ever lands on the same visual line as a prose row. ~keep
const GH1742_P4_TABLE_Y_OFFSET: f32 = 0.7;

/// GH#1742 (reproducer p4 shape): the entire left column, top to bottom, is a
/// 3-column table (wide last column, so only two internal gaps per row -- fix #1's
/// `MIN_GRID_ROW_GAP_COUNT` of four does not exclude these rows from the vote);
/// the right column is ordinary prose; a centred page number sits in the gutter.
///
/// Ten rows keep the plain 3-column shape and vote for their own internal gap
/// (deep inside the table); six rows collapse the second column into the third
/// (one wide cell starting right after the first), so they contribute no vote but
/// their wide cell occupies exactly the x-range the other ten rows vote for --
/// forcing that wrong median to both cut a span and cross
/// `MIN_DENSE_COLUMN_SPLIT_LINES` lines, which is what sends
/// `redirect_split_out_of_content` into the widened low-occupancy search rather
/// than leaving the (already-wrong) median untouched. `page_whitespace_corridors`
/// still finds nothing there (the page number closes the true gutter), and the
/// widened search's own candidate is refused by `both_sides_are_columns` unless
/// the left (table) side is allowed to be `Table`/`Mixed`/`Form` -- exactly the gap
/// fix #3 closes, mirroring what `reorder_band_columns` already accepts once a
/// split is actually handed to it.
fn gh1742_full_height_table_column_with_page_number() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..GH1742_P4_NORMAL_ROWS {
        let y = 900.0 - row as f32 * GH1742_P4_TABLE_ROW_HEIGHT - GH1742_P4_TABLE_Y_OFFSET;
        for (column, &(x, width)) in GH1742_P4_TABLE_COLUMNS.iter().enumerate() {
            spans.push(span_with_width(&format!("t{column}"), x, y, width, 6.5, 6.5));
        }
    }
    for row in 0..GH1742_P4_COLLAPSED_ROWS {
        let y = 900.0 - (GH1742_P4_NORMAL_ROWS + row) as f32 * GH1742_P4_TABLE_ROW_HEIGHT - GH1742_P4_TABLE_Y_OFFSET;
        let (col0_x, col0_width) = GH1742_P4_TABLE_COLUMNS[0];
        let (col2_x, col2_width) = GH1742_P4_TABLE_COLUMNS[2];
        spans.push(span_with_width("t0", col0_x, y, col0_width, 6.5, 6.5));
        spans.push(span_with_width(
            "wide",
            col0_x + col0_width,
            y,
            col2_x + col2_width - (col0_x + col0_width),
            6.5,
            6.5,
        ));
    }
    for row in 0..(GH1742_P4_NORMAL_ROWS + GH1742_P4_COLLAPSED_ROWS) {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("right column body text for row {row}"),
            GH1742_RIGHT_X,
            y,
            GH1742_RIGHT_WIDTH,
            11.0,
            11.0,
        ));
    }
    let page_number_width = 4.5;
    let page_number_x = GH1742_TRUE_GUTTER_MID_X - page_number_width / 2.0;
    spans.push(span_with_width("6", page_number_x, 40.0, page_number_width, 8.0, 8.0));
    spans
}

#[test]
fn dense_two_column_page_with_full_height_table_column_reorders_table_then_prose_gh1742() {
    let mut spans = gh1742_full_height_table_column_with_page_number();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_PAGE_WIDTH),
        "a full-height table column beside ordinary prose, with a page number in \
         the gutter, must still be reordered"
    );

    let mut expected = Vec::new();
    for _row in 0..GH1742_P4_NORMAL_ROWS {
        expected.extend((0..GH1742_P4_TABLE_COLUMNS.len()).map(|column| format!("t{column}")));
    }
    for _row in 0..GH1742_P4_COLLAPSED_ROWS {
        expected.push("t0".to_string());
        expected.push("wide".to_string());
    }
    expected.extend(
        (0..(GH1742_P4_NORMAL_ROWS + GH1742_P4_COLLAPSED_ROWS))
            .map(|row| format!("right column body text for row {row}")),
    );
    expected.push("6".to_string());

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "the table column must precede the prose column, with the page number \
         trailing as its own boundary line"
    );
}

const GH1742_P4B_INTRO_WIDTH: f32 = 200.0;

/// GH#1742 (reproducer p4, real mechanism, traced against `/1742.pdf` page 4 with a
/// temporary instrumented test -- 271 spans, 122 lines, `detect_split_x` = 186.392,
/// exactly one line crossing that split, 71 lines with an internal gap at it).
///
/// Unlike `gh1742_full_height_table_column_with_page_number` above, no span is
/// engineered to literally straddle the wrong split on more than one line: every
/// table row is a plain 3-column row (two internal gaps, below
/// `MIN_GRID_ROW_GAP_COUNT`, so fix #1 does not touch the vote), each row's own
/// gap is real whitespace, and the only span in the whole page that crosses
/// `detect_split_x`'s median is a single wide introductory line above the table
/// (the reporter's own carrier has exactly this shape: a paragraph before "Table
/// 2"). Before this fix, `redirect_split_out_of_content`'s `cuts_a_span` gate was
/// satisfied by that one intro line, but its own `lines_crossing` count then never
/// rose above 1 -- the ten table rows evidence the split is inside a column only
/// through their own internal gaps, never through a span crossing -- so the
/// widened corridor search never ran and the split stayed inside the table.
fn gh1742_full_height_table_column_no_crossing_spans() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    let (col0_x, _) = GH1742_P4_TABLE_COLUMNS[0];
    spans.push(span_with_width(
        "an introductory paragraph precedes the table on its own line",
        col0_x,
        910.0,
        GH1742_P4B_INTRO_WIDTH,
        8.0,
        8.0,
    ));
    for row in 0..GH1742_P4_NORMAL_ROWS {
        let y = 900.0 - row as f32 * GH1742_P4_TABLE_ROW_HEIGHT - GH1742_P4_TABLE_Y_OFFSET;
        for (column, &(x, width)) in GH1742_P4_TABLE_COLUMNS.iter().enumerate() {
            spans.push(span_with_width(&format!("t{column}"), x, y, width, 6.5, 6.5));
        }
    }
    for row in 0..GH1742_P4_NORMAL_ROWS {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("right column body text for row {row}"),
            GH1742_RIGHT_X,
            y,
            GH1742_RIGHT_WIDTH,
            11.0,
            11.0,
        ));
    }
    let page_number_width = 4.5;
    let page_number_x = GH1742_TRUE_GUTTER_MID_X - page_number_width / 2.0;
    spans.push(span_with_width("6", page_number_x, 40.0, page_number_width, 8.0, 8.0));
    spans
}

/// GH#1742 (reproducer p4, real mechanism): with no span crossing the wrong split
/// on more than one line, `redirect_split_out_of_content` must still be reached
/// through `lines_with_internal_gap_at`'s table-row evidence, and the page must
/// still reorder table-then-prose rather than emit top-to-bottom.
#[test]
fn dense_two_column_page_with_table_column_and_no_crossing_spans_reorders_table_then_prose_gh1742() {
    let spans = gh1742_full_height_table_column_no_crossing_spans();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    let detected = detect_split_x(&spans, &lines, GH1742_PAGE_WIDTH).expect("table rows vote for a split");
    let snapped = snap_split_left_of_hanging_labels(&spans, &lines, GH1742_PAGE_WIDTH, detected);
    let furniture_width = GH1742_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    assert_eq!(
        lines_crossing(&spans, &lines, furniture_width, snapped),
        1,
        "only the intro line may cross the wrong split, or this fixture no longer \
         exercises the no-span-crossing mechanism"
    );

    let mut spans = spans;
    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_PAGE_WIDTH),
        "a table column beside ordinary prose, with the wrong split crossed by only \
         one line, must still be reordered"
    );

    let mut expected = vec!["an introductory paragraph precedes the table on its own line".to_string()];
    for _row in 0..GH1742_P4_NORMAL_ROWS {
        expected.extend((0..GH1742_P4_TABLE_COLUMNS.len()).map(|column| format!("t{column}")));
    }
    expected.extend((0..GH1742_P4_NORMAL_ROWS).map(|row| format!("right column body text for row {row}")));
    expected.push("6".to_string());

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "the intro line and table column must precede the prose column, with the \
         page number trailing as its own boundary line"
    );
}

const GH1742_P1_PAGE_WIDTH: f32 = 595.28;

/// GH#1742 real reproducer, page 1, transcribed verbatim (one span per
/// `PdfDocument::extract_spans` entry, `x`/`y`/`width`/`height` unmodified) from
/// `/1742.pdf` -- not committed; see the issue's own geometry table. A five-column
/// table (`Pars`/`Ex anno`/`Valor` plus a narrow fifth column at `x=262`, right
/// edges up to `286.90`, matching the issue's `ignotum` stack) fills the lower half
/// of the left column; a centred page number (`"1"`, `x=295.42..299.87`) sits in
/// the gutter. Before fix #2, `corridor_is_hanging_label_indent` reads the fifth
/// column's narrow, left-aligned cells as a hanging-label stack (nothing
/// distinguishes them from a real clause number) and the widened corridor search
/// refuses the true gutter, leaving `detect_split_x`'s polluted median (inside the
/// table) as the final split.
fn gh1742_p1_real_reproducer_spans() -> Vec<TextSpan> {
    #[rustfmt::skip]
    let spans = vec![
        span_with_width("2.1. Lorem ipsum dolor sit amet", 38.00, 770.00, 133.05, 9.50, 9.50),
        span_with_width("incididunt ut labore et dolore magna aliqua enim ad minim veniam", 38.00, 759.55, 247.55, 8.50, 8.50),
        span_with_width("ut labore et dolore magna aliqua enim ad minim veniam quis", 38.00, 749.10, 227.23, 8.50, 8.50),
        span_with_width("labore et dolore magna aliqua enim ad minim veniam quis nostrud", 38.00, 738.65, 248.49, 8.50, 8.50),
        span_with_width("et dolore magna aliqua enim ad minim veniam quis nostrud", 38.00, 728.20, 222.50, 8.50, 8.50),
        span_with_width("dolore magna aliqua enim ad minim veniam quis nostrud", 38.00, 717.75, 213.05, 8.50, 8.50),
        span_with_width("magna aliqua enim ad minim veniam quis nostrud exercitation", 38.00, 707.30, 232.89, 8.50, 8.50),
        span_with_width("aliqua enim ad minim veniam quis nostrud exercitation ullamco", 38.00, 696.85, 236.19, 8.50, 8.50),
        span_with_width("enim ad minim veniam quis nostrud exercitation ullamco laboris", 38.00, 686.40, 238.54, 8.50, 8.50),
        span_with_width("ut labore et dolore magna aliqua enim ad minim veniam quis", 307.00, 686.40, 227.23, 8.50, 8.50),
        span_with_width("labore et dolore magna aliqua enim ad minim veniam quis nostrud", 307.00, 675.95, 248.49, 8.50, 8.50),
        span_with_width("2.2. Consectetur adipiscing elit", 38.00, 665.50, 129.36, 9.50, 9.50),
        span_with_width("velit esse cillum fugiat nulla pariatur excepteur sint occaecat", 38.00, 655.05, 225.81, 8.50, 8.50),
        span_with_width("esse cillum fugiat nulla pariatur excepteur sint occaecat cupidatat", 38.00, 644.60, 245.19, 8.50, 8.50),
        span_with_width("cillum fugiat nulla pariatur excepteur sint occaecat cupidatat non", 38.00, 634.15, 241.42, 8.50, 8.50),
        span_with_width("fugiat nulla pariatur excepteur sint occaecat cupidatat non proident", 38.00, 623.70, 250.41, 8.50, 8.50),
        span_with_width("nulla pariatur excepteur sint occaecat cupidatat non proident sunt", 38.00, 613.25, 245.68, 8.50, 8.50),
        span_with_width("pariatur excepteur sint occaecat cupidatat non proident sunt culpa", 38.00, 602.80, 248.05, 8.50, 8.50),
        span_with_width("minim veniam quis nostrud exercitation ullamco laboris nisi aliquip", 307.00, 602.80, 247.99, 8.50, 8.50),
        span_with_width("veniam quis nostrud exercitation ullamco laboris nisi aliquip ex ea", 307.00, 592.35, 246.12, 8.50, 8.50),
        span_with_width("Table 1", 38.00, 581.90, 23.34, 7.00, 7.00),
        span_with_width("Lorem ipsum dolor sit amet in consectetur adipiscing elit.", 38.00, 573.85, 175.84, 7.00, 7.00),
        span_with_width("Pars", 92.00, 563.80, 14.39, 7.00, 7.00),
        span_with_width("Ex anno", 140.00, 563.80, 25.68, 7.00, 7.00),
        span_with_width("Valor", 185.00, 563.80, 16.34, 7.00, 7.00),
        span_with_width("Dolor", 44.00, 555.75, 16.72, 7.00, 7.00),
        span_with_width("91%", 92.00, 555.75, 14.01, 7.00, 7.00),
        span_with_width("Anno 1983", 140.00, 555.75, 33.86, 7.00, 7.00),
        span_with_width("Praedictum", 185.00, 555.75, 35.40, 7.00, 7.00),
        span_with_width("Sit amet", 44.00, 547.70, 25.68, 7.00, 7.00),
        span_with_width("80.5%", 92.00, 547.70, 19.85, 7.00, 7.00),
        span_with_width("Anno 2023", 140.00, 547.70, 33.86, 7.00, 7.00),
        span_with_width("Exclusio", 185.00, 547.70, 26.06, 7.00, 7.00),
        span_with_width("Lorem", 44.00, 539.65, 19.84, 7.00, 7.00),
        span_with_width("40-70%", 92.00, 539.65, 24.12, 7.00, 7.00),
        span_with_width("Anno 2016", 140.00, 539.65, 33.86, 7.00, 7.00),
        span_with_width("Conflictus", 185.00, 539.65, 30.73, 7.00, 7.00),
        span_with_width("Ipsum", 44.00, 531.60, 19.06, 7.00, 7.00),
        span_with_width("10-20%", 92.00, 531.60, 24.12, 7.00, 7.00),
        span_with_width("Nulla", 140.00, 531.60, 15.95, 7.00, 7.00),
        span_with_width("Nullum", 185.00, 531.60, 21.78, 7.00, 7.00),
        span_with_width("Magna", 44.00, 523.55, 21.40, 7.00, 7.00),
        span_with_width("10-15%", 92.00, 523.55, 24.12, 7.00, 7.00),
        span_with_width("Anno 2001", 140.00, 523.55, 33.86, 7.00, 7.00),
        span_with_width("Peior", 185.00, 523.55, 16.34, 7.00, 7.00),
        span_with_width("Aliqua", 44.00, 515.50, 19.45, 7.00, 7.00),
        span_with_width("50-79%", 92.00, 515.50, 24.12, 7.00, 7.00),
        span_with_width("Anno 2019", 140.00, 515.50, 33.86, 7.00, 7.00),
        span_with_width("Melior", 185.00, 515.50, 19.05, 7.00, 7.00),
        span_with_width("Veniam", 44.00, 507.45, 23.73, 7.00, 7.00),
        span_with_width("5-55%", 92.00, 507.45, 20.23, 7.00, 7.00),
        span_with_width("Anno 1983", 140.00, 507.45, 33.86, 7.00, 7.00),
        span_with_width("Praedictum", 185.00, 507.45, 35.40, 7.00, 7.00),
        span_with_width("Nostrud", 44.00, 499.40, 24.51, 7.00, 7.00),
        span_with_width("62%", 92.00, 499.40, 14.01, 7.00, 7.00),
        span_with_width("Anno 2023", 140.00, 499.40, 33.86, 7.00, 7.00),
        span_with_width("Exclusio", 185.00, 499.40, 26.06, 7.00, 7.00),
        span_with_width("Ullamco", 44.00, 491.35, 25.28, 7.00, 7.00),
        span_with_width("33%", 92.00, 491.35, 14.01, 7.00, 7.00),
        span_with_width("Anno 2016", 140.00, 491.35, 33.86, 7.00, 7.00),
        span_with_width("Conflictus", 185.00, 491.35, 30.73, 7.00, 7.00),
        span_with_width("Laboris", 44.00, 483.30, 22.95, 7.00, 7.00),
        span_with_width("17%", 92.00, 483.30, 14.01, 7.00, 7.00),
        span_with_width("Nulla", 140.00, 483.30, 15.95, 7.00, 7.00),
        span_with_width("Nullum", 185.00, 483.30, 21.78, 7.00, 7.00),
        span_with_width("Nisi", 44.00, 475.25, 11.66, 7.00, 7.00),
        span_with_width("91%", 92.00, 475.25, 14.01, 7.00, 7.00),
        span_with_width("Anno 2001", 140.00, 475.25, 33.86, 7.00, 7.00),
        span_with_width("Peior", 185.00, 475.25, 16.34, 7.00, 7.00),
        span_with_width("Aliquip", 44.00, 467.20, 21.01, 7.00, 7.00),
        span_with_width("80.5%", 92.00, 467.20, 19.85, 7.00, 7.00),
        span_with_width("Anno 2019", 140.00, 467.20, 33.86, 7.00, 7.00),
        span_with_width("Melior", 185.00, 467.20, 19.05, 7.00, 7.00),
        span_with_width("Commodo", 44.00, 459.15, 32.28, 7.00, 7.00),
        span_with_width("40-70%", 92.00, 459.15, 24.12, 7.00, 7.00),
        span_with_width("Anno 1983", 140.00, 459.15, 33.86, 7.00, 7.00),
        span_with_width("Praedictum", 185.00, 459.15, 35.40, 7.00, 7.00),
        span_with_width("Duis", 44.00, 451.10, 14.00, 7.00, 7.00),
        span_with_width("10-20%", 92.00, 451.10, 24.12, 7.00, 7.00),
        span_with_width("Anno 2023", 140.00, 451.10, 33.86, 7.00, 7.00),
        span_with_width("Exclusio", 185.00, 451.10, 26.06, 7.00, 7.00),
        span_with_width("Aute", 44.00, 443.05, 14.40, 7.00, 7.00),
        span_with_width("10-15%", 92.00, 443.05, 24.12, 7.00, 7.00),
        span_with_width("Anno 2016", 140.00, 443.05, 33.86, 7.00, 7.00),
        span_with_width("Conflictus", 185.00, 443.05, 30.73, 7.00, 7.00),
        span_with_width("Irure", 44.00, 435.00, 14.39, 7.00, 7.00),
        span_with_width("50-79%", 92.00, 435.00, 24.12, 7.00, 7.00),
        span_with_width("Nulla", 140.00, 435.00, 15.95, 7.00, 7.00),
        span_with_width("Nullum", 185.00, 435.00, 21.78, 7.00, 7.00),
        span_with_width("Velit", 44.00, 426.95, 13.62, 7.00, 7.00),
        span_with_width("5-55%", 92.00, 426.95, 20.23, 7.00, 7.00),
        span_with_width("Anno 2001", 140.00, 426.95, 33.86, 7.00, 7.00),
        span_with_width("Peior", 185.00, 426.95, 16.34, 7.00, 7.00),
        span_with_width("Esse", 44.00, 418.90, 15.56, 7.00, 7.00),
        span_with_width("62%", 92.00, 418.90, 14.01, 7.00, 7.00),
        span_with_width("Anno 2019", 140.00, 418.90, 33.86, 7.00, 7.00),
        span_with_width("Melior", 185.00, 418.90, 19.05, 7.00, 7.00),
        span_with_width("Cillum", 44.00, 410.85, 19.44, 7.00, 7.00),
        span_with_width("33%", 92.00, 410.85, 14.01, 7.00, 7.00),
        span_with_width("Anno 1983", 140.00, 410.85, 33.86, 7.00, 7.00),
        span_with_width("Praedictum", 185.00, 410.85, 35.40, 7.00, 7.00),
        span_with_width("Fugiat", 44.00, 402.80, 19.45, 7.00, 7.00),
        span_with_width("17%", 92.00, 402.80, 14.01, 7.00, 7.00),
        span_with_width("Anno 2023", 140.00, 402.80, 33.86, 7.00, 7.00),
        span_with_width("Exclusio", 185.00, 402.80, 26.06, 7.00, 7.00),
        span_with_width("Nulla", 44.00, 394.75, 15.95, 7.00, 7.00),
        span_with_width("91%", 92.00, 394.75, 14.01, 7.00, 7.00),
        span_with_width("Anno 2016", 140.00, 394.75, 33.86, 7.00, 7.00),
        span_with_width("Conflictus", 185.00, 394.75, 30.73, 7.00, 7.00),
        span_with_width("Sint", 44.00, 386.70, 12.06, 7.00, 7.00),
        span_with_width("80.5%", 92.00, 386.70, 19.85, 7.00, 7.00),
        span_with_width("Nulla", 140.00, 386.70, 15.95, 7.00, 7.00),
        span_with_width("Nullum", 185.00, 386.70, 21.78, 7.00, 7.00),
        span_with_width("Culpa", 44.00, 378.65, 18.28, 7.00, 7.00),
        span_with_width("40-70%", 92.00, 378.65, 24.12, 7.00, 7.00),
        span_with_width("Anno 2001", 140.00, 378.65, 33.86, 7.00, 7.00),
        span_with_width("Peior", 185.00, 378.65, 16.34, 7.00, 7.00),
        span_with_width("Officia", 44.00, 370.60, 19.84, 7.00, 7.00),
        span_with_width("10-20%", 92.00, 370.60, 24.12, 7.00, 7.00),
        span_with_width("Anno 2019", 140.00, 370.60, 33.86, 7.00, 7.00),
        span_with_width("Melior", 185.00, 370.60, 19.05, 7.00, 7.00),
        span_with_width("Mollit", 44.00, 362.55, 16.33, 7.00, 7.00),
        span_with_width("10-15%", 92.00, 362.55, 24.12, 7.00, 7.00),
        span_with_width("Anno 1983", 140.00, 362.55, 33.86, 7.00, 7.00),
        span_with_width("Praedictum", 185.00, 362.55, 35.40, 7.00, 7.00),
        span_with_width("Anim", 44.00, 354.50, 15.95, 7.00, 7.00),
        span_with_width("50-79%", 92.00, 354.50, 24.12, 7.00, 7.00),
        span_with_width("Anno 2023", 140.00, 354.50, 33.86, 7.00, 7.00),
        span_with_width("Exclusio", 185.00, 354.50, 26.06, 7.00, 7.00),
        span_with_width("2.3. Sed do eiusmod tempor", 307.00, 770.00, 119.34, 9.50, 9.50),
        span_with_width("adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore", 307.00, 759.55, 251.34, 8.50, 8.50),
        span_with_width("elit sed do eiusmod tempor incididunt ut labore et dolore magna", 307.00, 749.10, 239.53, 8.50, 8.50),
        span_with_width("sed do eiusmod tempor incididunt ut labore et dolore magna aliqua", 307.00, 738.65, 251.34, 8.50, 8.50),
        span_with_width("do eiusmod tempor incididunt ut labore et dolore magna aliqua", 307.00, 728.20, 235.28, 8.50, 8.50),
        span_with_width("eiusmod tempor incididunt ut labore et dolore magna aliqua enim", 307.00, 717.75, 244.25, 8.50, 8.50),
        span_with_width("tempor incididunt ut labore et dolore magna aliqua enim ad minim", 307.00, 707.30, 246.60, 8.50, 8.50),
        span_with_width("incididunt ut labore et dolore magna aliqua enim ad minim veniam", 307.00, 696.85, 247.55, 8.50, 8.50),
        span_with_width("et dolore magna aliqua enim ad minim veniam quis nostrud", 307.00, 665.50, 222.50, 8.50, 8.50),
        span_with_width("dolore magna aliqua enim ad minim veniam quis nostrud", 307.00, 655.05, 213.05, 8.50, 8.50),
        span_with_width("magna aliqua enim ad minim veniam quis nostrud exercitation", 307.00, 644.60, 232.89, 8.50, 8.50),
        span_with_width("aliqua enim ad minim veniam quis nostrud exercitation ullamco", 307.00, 634.15, 236.19, 8.50, 8.50),
        span_with_width("enim ad minim veniam quis nostrud exercitation ullamco laboris", 307.00, 623.70, 238.54, 8.50, 8.50),
        span_with_width("ad minim veniam quis nostrud exercitation ullamco laboris nisi", 307.00, 613.25, 232.87, 8.50, 8.50),
        span_with_width("quis nostrud exercitation ullamco laboris nisi aliquip ex ea", 307.00, 581.90, 216.36, 8.50, 8.50),
        span_with_width("nostrud exercitation ullamco laboris nisi aliquip ex ea commodo", 307.00, 571.45, 238.08, 8.50, 8.50),
        span_with_width("Cura", 262.00, 563.80, 15.17, 7.00, 7.00),
        span_with_width("exercitation ullamco laboris nisi aliquip ex ea commodo consequat", 307.00, 561.00, 248.96, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 555.75, 24.90, 7.00, 7.00),
        span_with_width("ullamco laboris nisi aliquip ex ea commodo consequat duis aute", 307.00, 550.55, 239.99, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 547.70, 24.90, 7.00, 7.00),
        span_with_width("nullum", 262.00, 539.65, 20.62, 7.00, 7.00),
        span_with_width("laboris nisi aliquip ex ea commodo consequat duis aute irure in", 307.00, 540.10, 236.68, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 531.60, 24.90, 7.00, 7.00),
        span_with_width("nisi aliquip ex ea commodo consequat duis aute irure in", 307.00, 529.65, 209.29, 8.50, 8.50),
        span_with_width("peius", 262.00, 523.55, 16.73, 7.00, 7.00),
        span_with_width("aliquip ex ea commodo consequat duis aute irure in reprehenderit", 307.00, 519.20, 247.09, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 515.50, 24.90, 7.00, 7.00),
        span_with_width("ex ea commodo consequat duis aute irure in reprehenderit", 307.00, 508.75, 220.16, 8.50, 8.50),
        span_with_width("melius", 262.00, 507.45, 20.22, 7.00, 7.00),
        span_with_width("ignotum", 262.00, 499.40, 24.90, 7.00, 7.00),
        span_with_width("ea commodo consequat duis aute irure in reprehenderit voluptate", 307.00, 498.30, 245.68, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 491.35, 24.90, 7.00, 7.00),
        span_with_width("nullum", 262.00, 483.30, 20.62, 7.00, 7.00),
        span_with_width("2.4. Ut labore et dolore magna", 307.00, 477.40, 128.32, 9.50, 9.50),
        span_with_width("ignotum", 262.00, 475.25, 24.90, 7.00, 7.00),
        span_with_width("peius", 262.00, 467.20, 16.73, 7.00, 7.00),
        span_with_width("excepteur sint occaecat cupidatat non proident sunt culpa qui", 307.00, 466.95, 230.57, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 459.15, 24.90, 7.00, 7.00),
        span_with_width("sint occaecat cupidatat non proident sunt culpa qui officia deserunt", 307.00, 456.50, 250.89, 8.50, 8.50),
        span_with_width("melius", 262.00, 451.10, 20.22, 7.00, 7.00),
        span_with_width("occaecat cupidatat non proident sunt culpa qui officia deserunt", 307.00, 446.05, 235.30, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 443.05, 24.90, 7.00, 7.00),
        span_with_width("ignotum", 262.00, 435.00, 24.90, 7.00, 7.00),
        span_with_width("cupidatat non proident sunt culpa qui officia deserunt mollit anim id", 307.00, 435.60, 250.87, 8.50, 8.50),
        span_with_width("nullum", 262.00, 426.95, 20.62, 7.00, 7.00),
        span_with_width("non proident sunt culpa qui officia deserunt mollit anim id est", 307.00, 425.15, 227.72, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 418.90, 24.90, 7.00, 7.00),
        span_with_width("proident sunt culpa qui officia deserunt mollit anim id est laborum", 307.00, 414.70, 244.24, 8.50, 8.50),
        span_with_width("peius", 262.00, 410.85, 16.73, 7.00, 7.00),
        span_with_width("sunt culpa qui officia deserunt mollit anim id est laborum lorem", 307.00, 404.25, 234.78, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 402.80, 24.90, 7.00, 7.00),
        span_with_width("melius", 262.00, 394.75, 20.22, 7.00, 7.00),
        span_with_width("culpa qui officia deserunt mollit anim id est laborum lorem ipsum", 307.00, 393.80, 241.38, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 386.70, 24.90, 7.00, 7.00),
        span_with_width("qui officia deserunt mollit anim id est laborum lorem ipsum dolor sit", 307.00, 383.35, 250.83, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 378.65, 24.90, 7.00, 7.00),
        span_with_width("nullum", 262.00, 370.60, 20.62, 7.00, 7.00),
        span_with_width("officia deserunt mollit anim id est laborum lorem ipsum dolor sit", 307.00, 372.90, 237.12, 8.50, 8.50),
        span_with_width("ignotum", 262.00, 362.55, 24.90, 7.00, 7.00),
        span_with_width("deserunt mollit anim id est laborum lorem ipsum dolor sit amet", 307.00, 362.45, 233.82, 8.50, 8.50),
        span_with_width("peius", 262.00, 354.50, 16.73, 7.00, 7.00),
        span_with_width("mollit anim id est laborum lorem ipsum dolor sit amet consectetur", 307.00, 352.00, 244.68, 8.50, 8.50),
        span_with_width("anim id est laborum lorem ipsum dolor sit amet consectetur", 307.00, 341.55, 222.49, 8.50, 8.50),
        span_with_width("id est laborum lorem ipsum dolor sit amet consectetur adipiscing", 307.00, 331.10, 241.86, 8.50, 8.50),
        span_with_width("est laborum lorem ipsum dolor sit amet consectetur adipiscing elit", 307.00, 320.65, 246.11, 8.50, 8.50),
        span_with_width("laborum lorem ipsum dolor sit amet consectetur adipiscing elit sed", 307.00, 310.20, 248.47, 8.50, 8.50),
        span_with_width("lorem ipsum dolor sit amet consectetur adipiscing elit sed do", 307.00, 299.75, 227.22, 8.50, 8.50),
        span_with_width("ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod", 307.00, 289.30, 238.09, 8.50, 8.50),
        span_with_width("dolor sit amet consectetur adipiscing elit sed do eiusmod tempor", 307.00, 278.85, 241.88, 8.50, 8.50),
        span_with_width("sit amet consectetur adipiscing elit sed do eiusmod tempor", 307.00, 268.40, 220.62, 8.50, 8.50),
        span_with_width("amet consectetur adipiscing elit sed do eiusmod tempor incididunt", 307.00, 257.95, 248.02, 8.50, 8.50),
        span_with_width("consectetur adipiscing elit sed do eiusmod tempor incididunt ut", 307.00, 247.50, 236.21, 8.50, 8.50),
        span_with_width("adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore", 307.00, 237.05, 251.34, 8.50, 8.50),
        span_with_width("elit sed do eiusmod tempor incididunt ut labore et dolore magna", 307.00, 226.60, 239.53, 8.50, 8.50),
        span_with_width("sed do eiusmod tempor incididunt ut labore et dolore magna aliqua", 307.00, 216.15, 251.34, 8.50, 8.50),
        span_with_width("do eiusmod tempor incididunt ut labore et dolore magna aliqua", 307.00, 205.70, 235.28, 8.50, 8.50),
        span_with_width("eiusmod tempor incididunt ut labore et dolore magna aliqua enim", 307.00, 195.25, 244.25, 8.50, 8.50),
        span_with_width("tempor incididunt ut labore et dolore magna aliqua enim ad minim", 307.00, 184.80, 246.60, 8.50, 8.50),
        span_with_width("incididunt ut labore et dolore magna aliqua enim ad minim veniam", 307.00, 174.35, 247.55, 8.50, 8.50),
        span_with_width("1", 295.42, 30.00, 4.45, 8.00, 8.00),
    ];
    spans
}

/// GH#1742: the fifth table column's narrow cells (`x=262`, right edge `286.90`)
/// must not be read as a hanging-label stack -- nothing follows any of them on
/// their own line past the corridor, unlike a real clause number.
#[test]
fn corridor_is_hanging_label_indent_rejects_a_table_edge_column_gh1742() {
    let spans = gh1742_p1_real_reproducer_spans();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    let page_width = GH1742_P1_PAGE_WIDTH;
    let max_label_width = page_width * MAX_DENSE_COLUMN_SPLIT_SNAP_SPAN_FRACTION;
    // The corridor the widened search actually finds on this page: the true
    // gutter, narrowed by the centred page number to a single crossing line. ~keep
    let corridor = (286.899, 307.0);

    assert!(
        !corridor_is_hanging_label_indent(&spans, &lines, max_label_width, corridor),
        "a table's edge column must not disqualify the page's real gutter as a \
         hanging-label indent"
    );
}

/// GH#1742 end to end (reproducer page 1, verbatim geometry): the page must
/// reorder column-major -- the whole left column (prose, then the five-column
/// table) followed by the whole right column, with the centred page number left
/// as its own trailing boundary line. Before fix #2,
/// `reorder_dense_two_column_page` leaves the median inside the table (`~240`),
/// every straddling prose line becomes a single-line boundary band, and the page
/// comes out with both columns interleaved -- the reported `2.1 … 2.3` weld.
#[test]
fn dense_two_column_page_reorders_by_column_on_real_reproducer_page_one_gh1742() {
    let mut spans = gh1742_p1_real_reproducer_spans();
    let original_order: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_P1_PAGE_WIDTH),
        "a two-column page with a five-column table in the lower half of one \
         column and a page number in the gutter must still be reordered"
    );

    let reordered: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();
    assert_ne!(
        reordered, original_order,
        "the page must not be left in its original interleaved order"
    );

    // The left column's first heading must now be immediately followed by the
    // left column's own next paragraph, not by the right column's `2.3` heading
    // (the reported weld) or by any table cell.
    let heading_index = reordered
        .iter()
        .position(|text| text == "2.1. Lorem ipsum dolor sit amet")
        .expect("left column's first heading must survive the reorder");
    assert_eq!(
        reordered[heading_index + 1],
        "incididunt ut labore et dolore magna aliqua enim ad minim veniam",
        "the left column's heading must be followed by its own paragraph, not by \
         the right column's heading or a table cell"
    );

    // The whole left column (ending in the table's last row) must precede the
    // whole right column (starting with its own heading `2.3.`).
    let last_table_cell_index = reordered
        .iter()
        .position(|text| text == "Anim")
        .expect("the table's last row must survive the reorder");
    let right_heading_index = reordered
        .iter()
        .position(|text| text == "2.3. Sed do eiusmod tempor")
        .expect("the right column's heading must survive the reorder");
    assert!(
        last_table_cell_index < right_heading_index,
        "the left column, table included, must be emitted before the right column"
    );
}
