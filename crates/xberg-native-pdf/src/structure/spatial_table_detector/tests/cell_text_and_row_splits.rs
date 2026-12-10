use super::*;

/// Empty input passes through unchanged.
#[test]
fn consolidate_empty_input() {
    let merged = consolidate_adjacent_table_fragments(vec![]);
    assert!(merged.is_empty());
}

/// Single-table input passes through unchanged (nothing to merge).
#[test]
fn consolidate_single_table_passthrough() {
    let t = make_fragment(90.0, 480.0, 420.0, 16.0, 8);
    let merged = consolidate_adjacent_table_fragments(vec![t]);
    assert_eq!(merged.len(), 1);
}

/// Adjacent spans with a sub-em gap must NOT have a separator
/// inserted.  Models `60000` + `≤` + `Q` + `＜` + `80000`
/// where the operator glyphs touch / slightly overlap the digit
/// glyphs and must be rendered as a single compound token.
#[test]
fn cell_span_separator_no_space_for_tight_glyphs() {
    let prev = ts("60000≤Q", 100.0, 200.0, 39.8, 10.6);
    let curr = ts("＜", 139.8, 200.0, 10.6, 10.6);
    assert_eq!(cell_span_separator(&prev, &curr), "");
}

/// Adjacent spans with a real gap (clear word boundary) get a
/// single space separator inserted.
#[test]
fn cell_span_separator_inserts_space_for_real_gap() {
    let prev = ts("Quarter", 100.0, 200.0, 30.0, 10.0);
    let curr = ts("Total", 140.0, 200.0, 25.0, 10.0); // gap = 10pt = 1em ~keep
    assert_eq!(cell_span_separator(&prev, &curr), " ");
}

/// CJK ↔ fullwidth-operator boundary suppresses separator even when
/// the geometric gap would otherwise warrant a space.
#[test]
fn cell_span_separator_suppresses_cjk_fullwidth_boundary() {
    let prev = ts("中", 100.0, 200.0, 12.0, 12.0);
    let curr = ts("＜", 115.0, 200.0, 12.0, 12.0); // gap = 3pt = 0.25 em ~keep
    assert_eq!(cell_span_separator(&prev, &curr), "");
}

/// Trailing whitespace on the preceding span suppresses separator
/// (no double-space).
#[test]
fn cell_span_separator_suppresses_on_existing_trailing_space() {
    let prev = ts("Quarter ", 100.0, 200.0, 35.0, 10.0);
    let curr = ts("Total", 140.0, 200.0, 25.0, 10.0);
    assert_eq!(cell_span_separator(&prev, &curr), "");
}

/// GH#1948: the table word source marks a word that its source span
/// separated with a whitespace by prefixing the word's text with a space.
/// When the two words' boxes abut (a tight face draws the space glyph over
/// its neighbours), the separator must not add a *second* space, and the
/// one carried in the text must survive.
#[test]
fn cell_text_keeps_a_source_space_between_abutting_words() {
    let spans = vec![
        ts("corrispettivi", 100.0, 200.0, 37.7, 7.83),
        ts(" superiori", 137.0, 200.0, 27.6, 7.83),
    ];
    assert_eq!(extract_cell_text(&[0, 1], &spans), "corrispettivi superiori");
}

/// GH#2092: a native PDF may draw the leading digits and the locale's
/// thousands-separator group as separate words with a visible glyph gap. ~keep
#[test]
fn cell_text_keeps_numeric_separator_group_attached() {
    for separator in ['.', ',', '\u{066B}', '\u{066C}'] {
        let suffix = format!("{separator}804");
        let spans = vec![
            ts("59", 100.0, 200.0, 10.0, 10.0),
            ts(&suffix, 113.0, 200.0, 20.0, 10.0),
        ];

        assert_eq!(extract_cell_text(&[0, 1], &spans), format!("59{separator}804"));
    }
}

#[test]
fn cell_text_keeps_a_raised_marker_after_the_text_it_follows() {
    let spans = vec![
        ts("59.19*^", 143.0, 202.0, 30.0, 5.0),
        ts("142.56 \u{b1}", 100.0, 200.0, 40.0, 8.0),
    ];
    assert_eq!(extract_cell_text(&[0, 1], &spans), "142.56 \u{b1} 59.19*^");
}

#[test]
fn cell_text_orders_spans_by_x_within_the_line_it_groups_them_into() {
    let spans = vec![ts("2", 106.0, 201.0, 6.0, 8.0), ts("1", 100.0, 199.0, 6.0, 12.0)];
    assert_eq!(extract_cell_text(&[0, 1], &spans), "12");
}

#[test]
fn cell_text_reads_an_upside_down_line_toward_decreasing_x() {
    let mut spans = vec![
        ts("Second", 40.0, 200.0, 30.0, 10.0),
        ts("First", 100.0, 200.0, 30.0, 10.0),
    ];
    for span in &mut spans {
        span.rotation_degrees = 180.0;
    }
    assert_eq!(extract_cell_text(&[0, 1], &spans), "First Second");
}

#[test]
fn cell_text_keeps_logical_order_for_right_to_left_words_on_one_line() {
    let spans = vec![
        ts("\u{5E9}\u{5DC}\u{5D5}\u{5DD}", 100.0, 200.0, 30.0, 10.0),
        ts("\u{5E2}\u{5D5}\u{5DC}\u{5DD}", 40.0, 200.0, 30.0, 10.0),
    ];
    let text = extract_cell_text(&[0, 1], &spans);
    assert!(
        text.find('\u{5E9}') < text.find('\u{5E2}'),
        "right-to-left words were re-sorted by x: {text:?}"
    );
}

#[test]
fn cell_text_does_not_attach_sentence_punctuation() {
    let spans = vec![
        ts("Section", 100.0, 200.0, 10.0, 10.0),
        ts(".", 113.0, 200.0, 20.0, 10.0),
    ];

    assert_eq!(extract_cell_text(&[0, 1], &spans), "Section .");
}

/// A word that opens a cell can carry the same source-space prefix, but a
/// cell's first word has no preceding word to separate from; the leading
/// space must not leak into the cell text (GH#1948).
#[test]
fn cell_text_trims_a_source_space_prefix_at_the_cell_start() {
    let spans = vec![ts(" 400", 100.0, 200.0, 20.0, 7.83)];
    assert_eq!(extract_cell_text(&[0], &spans), "400");
}

/// Reproduces xberg-io/xberg#1555: a drawn row band whose baselines are
/// 288.7 (col0), 294.7/282.7 (col1, wraps to 2 lines) and
/// 300.7/288.7/276.7 (col2, wraps to 3 lines). Clustering naively at
/// `strict()`'s `row_tolerance` of 1.0 yields 5 Y-clusters, and only the
/// 288.7 cluster (col0 + col2's middle line) has evidence in >= 2
/// columns. The split must be rejected in full and the drawn band must
/// survive as the single row it was already built as. ~keep
#[test]
fn split_rows_by_text_positions_keeps_drawn_band_as_one_row_when_only_one_cell_wraps() {
    let spans = vec![
        create_test_span("1", 90.2, 288.7, 5.0, 0.0),
        create_test_span("Versterking van het", 118.6, 294.7, 60.0, 0.0),
        create_test_span("MKB-segment", 118.6, 282.7, 40.0, 0.0),
        create_test_span("Ontwikkel gerichte campagnes", 246.1, 300.7, 90.0, 0.0),
        create_test_span("een vereenvoudigde waardepropositie", 246.1, 288.7, 100.0, 0.0),
        create_test_span("om de conversie te verhogen.", 246.1, 276.7, 90.0, 0.0),
    ];

    let row = TableRow {
        cells: vec![
            prose_cell("1"),
            prose_cell("Versterking van het MKB-segment"),
            prose_cell(
                "Ontwikkel gerichte campagnes een vereenvoudigde waardepropositie \
                     om de conversie te verhogen.",
            ),
        ],
        is_header: false,
    };

    let row_cell_span_indices = vec![vec![vec![0], vec![1, 2], vec![3, 4, 5]]];
    let config = TableDetectionConfig::strict();

    let result = split_rows_by_text_positions(vec![row], &row_cell_span_indices, &spans, &config);

    assert_eq!(
        result.len(),
        1,
        "one wrapped cell must not fracture the drawn band into extra rows"
    );
    assert_eq!(result[0].cells[0].text, "1");
    assert_eq!(result[0].cells[1].text, "Versterking van het MKB-segment");
}

#[test]
fn split_rows_by_text_positions_keeps_single_column_split_behavior() {
    let spans = vec![
        create_test_span("Label", 10.0, 200.0, 30.0, 0.0),
        create_test_span("Value", 10.0, 180.0, 30.0, 0.0),
    ];
    let row = TableRow {
        cells: vec![prose_cell("Label Value")],
        is_header: false,
    };
    let row_cell_span_indices = vec![vec![vec![0, 1]]];

    let result = split_rows_by_text_positions(
        vec![row],
        &row_cell_span_indices,
        &spans,
        &TableDetectionConfig::strict(),
    );

    assert_eq!(
        result.len(),
        2,
        "the two-column evidence floor must be capped for one-column bands"
    );
    assert_eq!(result[0].cells[0].text, "Label");
    assert_eq!(result[1].cells[0].text, "Value");
}

/// Page-3-shaped downstream regression for #1555: one header band and three
/// data bands each contain 1/2/3-line cells on staggered baselines. Keeping
/// every drawn band whole must leave a four-row, three-column table that
/// clears the real-grid gate; the old sixteen-row expansion failed it at 4/16.
#[test]
fn wrapped_drawn_bands_remain_a_real_four_row_grid() {
    let mut spans = vec![
        create_test_span("#", 90.2, 330.0, 5.0, 0.0),
        create_test_span("Aanbeveling", 118.6, 330.0, 60.0, 0.0),
        create_test_span("Toelichting", 246.1, 330.0, 90.0, 0.0),
    ];
    let mut rows = vec![TableRow {
        cells: vec![prose_cell("#"), prose_cell("Aanbeveling"), prose_cell("Toelichting")],
        is_header: true,
    }];
    let mut row_cell_span_indices = vec![vec![vec![0], vec![1], vec![2]]];

    for (row_number, baseline) in [(1, 288.7), (2, 242.7), (3, 196.7)] {
        let start = spans.len();
        spans.extend([
            create_test_span(&row_number.to_string(), 90.2, baseline, 5.0, 0.0),
            create_test_span("Versterking van het", 118.6, baseline + 6.0, 60.0, 0.0),
            create_test_span("MKB-segment", 118.6, baseline - 6.0, 40.0, 0.0),
            create_test_span("Ontwikkel gerichte campagnes", 246.1, baseline + 12.0, 90.0, 0.0),
            create_test_span("een vereenvoudigde waardepropositie", 246.1, baseline, 100.0, 0.0),
            create_test_span("om de conversie te verhogen.", 246.1, baseline - 12.0, 90.0, 0.0),
        ]);
        rows.push(TableRow {
            cells: vec![
                prose_cell(&row_number.to_string()),
                prose_cell("Versterking van het MKB-segment"),
                prose_cell(
                    "Ontwikkel gerichte campagnes een vereenvoudigde waardepropositie \
                         om de conversie te verhogen.",
                ),
            ],
            is_header: false,
        });
        row_cell_span_indices.push(vec![
            vec![start],
            vec![start + 1, start + 2],
            vec![start + 3, start + 4, start + 5],
        ]);
    }

    let rows = split_rows_by_text_positions(rows, &row_cell_span_indices, &spans, &TableDetectionConfig::strict());
    let table = Table {
        rows,
        has_header: true,
        col_count: 3,
        bbox: None,
        closed_box: false,
    };

    assert_eq!(table.rows.len(), 4, "four producer-drawn bands must remain four rows");
    assert!(
        table.is_real_grid(),
        "the repaired table must survive the downstream real-grid gate"
    );
    assert_eq!(table.rows[1].cells[0].text, "1");
    assert_eq!(table.rows[1].cells[1].text, "Versterking van het MKB-segment");
    assert_eq!(table.rows[3].cells[0].text, "3");
    assert_eq!(table.rows[3].cells[1].text, "Versterking van het MKB-segment");
}

/// #2169: one drawn band whose cells wrap onto different numbers of lines stays one record.
#[test]
fn split_rows_by_text_positions_keeps_a_record_whose_cells_wrap_on_staggered_baselines() {
    let spans = vec![
        create_test_span("BAYVIEW IRON WORKS", 10.0, 230.0, 80.0, 0.0),
        create_test_span("YES; MBE,", 120.0, 220.0, 40.0, 0.0),
        create_test_span("STRUCTURAL STEEL, METAL", 180.0, 220.0, 90.0, 0.0),
        create_test_span("02", 0.0, 210.0, 8.0, 0.0),
        create_test_span("1235 THOMAS AVE.", 10.0, 210.0, 70.0, 0.0),
        create_test_span("$17,500", 290.0, 210.0, 30.0, 0.0),
        create_test_span("MICRO", 120.0, 200.0, 30.0, 0.0),
        create_test_span("FABRICATIONS", 180.0, 200.0, 50.0, 0.0),
        create_test_span("SAN FRANCISCO, CA 94124", 10.0, 190.0, 90.0, 0.0),
    ];
    let row = TableRow {
        cells: vec![
            prose_cell("02"),
            prose_cell("BAYVIEW IRON WORKS 1235 THOMAS AVE. SAN FRANCISCO, CA 94124"),
            prose_cell("YES; MBE, MICRO"),
            prose_cell("STRUCTURAL STEEL, METAL FABRICATIONS"),
            prose_cell("$17,500"),
        ],
        is_header: false,
    };
    let indices = vec![vec![vec![3], vec![0, 4, 8], vec![1, 6], vec![2, 7], vec![5]]];

    let out = split_rows_by_text_positions(vec![row], &indices, &spans, &TableDetectionConfig::strict());

    assert_eq!(out.len(), 1, "one record must not be split into its wrapped lines");
}

#[test]
fn split_rows_by_text_positions_retains_merged_blank_leading_column() {
    let widths = [2, 1, 1];
    let (row, indices, spans) = merged_split_row(&widths, &[false, true, true]);
    let out = split_rows_by_text_positions(vec![row], &indices, &spans, &TableDetectionConfig::strict());
    assert_eq!(out.len(), 2, "genuine multi-row band must still split");
    for r in &out {
        assert_eq!(r.cells.iter().map(|c| c.colspan).collect::<Vec<_>>(), widths);
        assert_eq!(r.cells.iter().map(|c| c.colspan).sum::<u32>(), 4);
        assert!(r.cells[0].text.is_empty());
    }
    assert_eq!(out[0].cells[1].text, "C1L0");
    assert_eq!(out[1].cells[2].text, "C2L1");
}

#[test]
fn split_rows_by_text_positions_retains_middle_merged_cell_and_blank_trailing_cell() {
    let widths = [1, 3, 2];
    let (row, indices, spans) = merged_split_row(&widths, &[true, true, false]);
    let out = split_rows_by_text_positions(vec![row], &indices, &spans, &TableDetectionConfig::strict());
    assert_eq!(out.len(), 2);
    for r in &out {
        assert_eq!(r.cells.iter().map(|c| c.colspan).collect::<Vec<_>>(), widths);
        assert!(r.cells[2].text.is_empty());
        assert!(r.cells.iter().all(|c| c.rowspan == 1));
    }
}

#[test]
fn split_rows_by_text_positions_unmerged_band_control() {
    let widths = [1, 1, 1];
    let (row, indices, spans) = merged_split_row(&widths, &[true, true, false]);
    let out = split_rows_by_text_positions(vec![row], &indices, &spans, &TableDetectionConfig::strict());
    assert_eq!(out.len(), 2);
    for r in &out {
        assert_eq!(r.cells.iter().map(|c| c.colspan).collect::<Vec<_>>(), widths);
    }
}

#[test]
fn split_rows_by_text_positions_keeps_unsplit_colspans() {
    let widths = [2, 1, 1];
    let (row, indices, spans) = merged_split_row(&widths, &[false, true, false]);
    let out = split_rows_by_text_positions(vec![row], &indices, &spans, &TableDetectionConfig::strict());
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].cells.iter().map(|c| c.colspan).collect::<Vec<_>>(), widths);
}

/// The hybrid case `split_rows_by_text_positions` exists for: vertical
/// column lines exist but no horizontal rule separates two real rows
/// crammed into one intersection cell. Each candidate row has
/// independent text in both columns, so this split must be kept intact
/// and produce exactly 2 rows in page order. ~keep
#[test]
fn split_rows_by_text_positions_splits_genuine_multi_row_band_with_two_column_evidence() {
    let spans = vec![
        create_test_span("Alice", 10.0, 200.0, 30.0, 0.0),
        create_test_span("30", 60.0, 200.0, 10.0, 0.0),
        create_test_span("Bob", 10.0, 180.0, 30.0, 0.0),
        create_test_span("25", 60.0, 180.0, 10.0, 0.0),
    ];

    let row = TableRow {
        cells: vec![prose_cell("Alice Bob"), prose_cell("30 25")],
        is_header: false,
    };

    let row_cell_span_indices = vec![vec![vec![0, 2], vec![1, 3]]];
    let config = TableDetectionConfig::strict();

    let result = split_rows_by_text_positions(vec![row], &row_cell_span_indices, &spans, &config);

    assert_eq!(result.len(), 2, "two genuinely distinct rows must survive the split");
    assert_eq!(result[0].cells[0].text, "Alice");
    assert_eq!(result[0].cells[1].text, "30");
    assert_eq!(result[1].cells[0].text, "Bob");
    assert_eq!(result[1].cells[1].text, "25");
}

/// REGRESSION xberg-io/xberg#1565: a producer-drawn band mixing genuine multi-column data
/// rows with a single-column section lead-in ("Mogelijke oorzaken:") must not collapse
/// back into one mega-row just because the lead-in itself lacks two-column evidence. The
/// two data rows are independently evidenced, so the split is accepted; the lead-in shares
/// no column with anything to its left/right that it doesn't already have on its own — it
/// is the topmost cluster and has no cluster above it to fold into — so it must survive as
/// its own one-cell-wide row instead of being fused into a data row's cell. ~keep
#[test]
fn split_rows_by_text_positions_keeps_heading_line_separate_amid_multi_column_rows() {
    let spans = vec![
        create_test_span("Mogelijke oorzaken:", 10.0, 220.0, 100.0, 0.0),
        create_test_span("Symptom A", 10.0, 200.0, 40.0, 0.0),
        create_test_span("Cause A", 60.0, 200.0, 40.0, 0.0),
        create_test_span("Symptom B", 10.0, 180.0, 40.0, 0.0),
        create_test_span("Cause B", 60.0, 180.0, 40.0, 0.0),
    ];

    let row = TableRow {
        cells: vec![
            prose_cell("Mogelijke oorzaken: Symptom A Symptom B"),
            prose_cell("Cause A Cause B"),
        ],
        is_header: false,
    };

    let row_cell_span_indices = vec![vec![vec![0, 1, 3], vec![2, 4]]];
    let config = TableDetectionConfig::strict();

    let result = split_rows_by_text_positions(vec![row], &row_cell_span_indices, &spans, &config);

    assert_eq!(
        result.len(),
        3,
        "the heading and both genuine data rows must each survive as their own row"
    );
    assert_eq!(result[0].cells[0].text, "Mogelijke oorzaken:");
    assert_eq!(
        result[0].cells[1].text, "",
        "the heading must not be fused into a data row's cell text"
    );
    assert_eq!(result[1].cells[0].text, "Symptom A");
    assert_eq!(result[1].cells[1].text, "Cause A");
    assert_eq!(result[2].cells[0].text, "Symptom B");
    assert_eq!(result[2].cells[1].text, "Cause B");
}

/// FINDING 2 (adversarial review): does the #1565 row-split fix create a new
/// single-cell-wide row shaped exactly like `strip_form_numbering_artifacts`'s Phase 1
/// numbering-artifact signature (every cell empty or a lone digit 1-9, with at least one
/// lone digit) out of what used to be a non-foldable single-column lead-in? Runs the
/// *whole* `finalize_intersection_tables` pipeline (split, then artifact-strip, then
/// empty-row table segmentation) rather than just `split_rows_by_text_positions`, since
/// that is the real caller order and Phase 1 runs immediately after the split.
///
/// `min_table_cells` is deliberately set to 1 so the outer table-emission gate cannot
/// mask what happens to this one row -- the question under test is row-level survival,
/// not table-level acceptance.
#[test]
fn finalize_intersection_tables_deletes_lone_digit_lead_in_row() {
    let spans = vec![
        create_test_span("5", 10.0, 220.0, 5.0, 0.0),
        create_test_span("Symptom A", 10.0, 200.0, 40.0, 0.0),
        create_test_span("Cause A", 60.0, 200.0, 40.0, 0.0),
        create_test_span("Symptom B", 10.0, 180.0, 40.0, 0.0),
        create_test_span("Cause B", 60.0, 180.0, 40.0, 0.0),
    ];

    let row = TableRow {
        cells: vec![prose_cell("5 Symptom A Symptom B"), prose_cell("Cause A Cause B")],
        is_header: false,
    };

    let row_cell_span_indices = vec![vec![vec![0, 1, 3], vec![2, 4]]];
    let config = TableDetectionConfig {
        min_table_cells: 1,
        ..TableDetectionConfig::strict()
    };

    // Confirm, as a checkpoint, that the split itself still isolates "5" into its own
    // one-cell-wide row -- the same shape as the heading test above, just digit-shaped
    // instead of alphabetic. If this checkpoint ever stops holding the rest of this test
    // is testing a different mechanism than the one under review.
    let split_only = split_rows_by_text_positions(vec![row.clone()], &row_cell_span_indices, &spans, &config);
    assert_eq!(
        split_only.len(),
        3,
        "checkpoint: split must isolate the lead-in as its own row"
    );
    assert_eq!(split_only[0].cells[0].text, "5");
    assert_eq!(split_only[0].cells[1].text, "");

    let tables = finalize_intersection_tables(vec![row], &row_cell_span_indices, &spans, &config, 2, None);

    assert_eq!(tables.len(), 1, "the two evidenced data rows must still form one table");
    let surviving_rows: Vec<Vec<&str>> = tables[0]
        .rows
        .iter()
        .map(|r| r.cells.iter().map(|c| c.text.as_str()).collect())
        .collect();

    // Documents observed behavior: Phase 1 of `strip_form_numbering_artifacts` deletes
    // this row whole. This is the same rule the module already pins for a row that was
    // ALWAYS a standalone lone-digit row (`test_strip_form_numbering_artifacts` row 0):
    // that rule is not new, and reachable-from-a-real-band content shaped exactly like a
    // classic form row-number (a bare digit, sharing no column with any neighboring data)
    // is indistinguishable, by any signal Phase 1 has, from the artifact it exists to
    // remove. Judgment call: NOT a regression fix here -- see the finding-2 report for
    // why a content-preserving change is not being made.
    assert_eq!(
        surviving_rows,
        vec![vec!["Symptom A", "Cause A"], vec!["Symptom B", "Cause B"]],
        "lone-digit lead-in row is removed by Phase 1, same as a pre-existing standalone artifact row"
    );
}

/// "CLEARED" CLAIM 1 (adversarial review): a multi-hop fold chain must not manufacture
/// column evidence that was never actually present. Three-cluster band: the topmost and
/// bottommost clusters are each independently evidenced (2 columns), and a middle
/// deficient cluster carries text in only ONE of those two columns. The deficient
/// cluster's own column footprint ({0}) is a subset of the cluster above it ({0, 1}), so
/// it is allowed to fold -- but the emitted rows must still reflect only the columns each
/// physical cluster actually had text in; folding must never cause a group's rendered
/// column count, or the per-column text, to exceed what the real spans support.
#[test]
fn split_rows_by_text_positions_fold_chain_does_not_fabricate_column_evidence() {
    let spans = vec![
        // Bottom cluster (y=180): evidenced, both columns. ~keep
        create_test_span("Alice", 10.0, 180.0, 30.0, 0.0),
        create_test_span("30", 60.0, 180.0, 10.0, 0.0),
        // Middle cluster (y=200): deficient, column 0 only -- a wrapped continuation of
        // the row above it (y=220), not of the row below. ~keep
        create_test_span("continued", 10.0, 200.0, 40.0, 0.0),
        // Top cluster (y=220): evidenced, both columns. ~keep
        create_test_span("Bob", 10.0, 220.0, 30.0, 0.0),
        create_test_span("25", 60.0, 220.0, 10.0, 0.0),
    ];

    let row = TableRow {
        cells: vec![prose_cell("Alice continued Bob"), prose_cell("30 25")],
        is_header: false,
    };

    let row_cell_span_indices = vec![vec![vec![0, 2, 3], vec![1, 4]]];
    let config = TableDetectionConfig::strict();

    let result = split_rows_by_text_positions(vec![row], &row_cell_span_indices, &spans, &config);

    assert_eq!(
        result.len(),
        2,
        "the deficient middle cluster must fold, not survive alone"
    );
    // Top group (y=220 anchor with y=200 folded in): column 0 gets both lines, column 1
    // only ever had "25" -- folding must not invent a "25 continued" or duplicate value. ~keep
    assert_eq!(result[0].cells[0].text, "Bob\ncontinued");
    assert_eq!(
        result[0].cells[1].text, "25",
        "folding a column-0-only cluster must not fabricate evidence in column 1"
    );
    assert_eq!(result[1].cells[0].text, "Alice");
    assert_eq!(result[1].cells[1].text, "30");
}

/// "CLEARED" CLAIM 2 (adversarial review): every span fed into a deficient-cluster-heavy
/// band must land in exactly one output cell -- never duplicated across two groups, and
/// never silently dropped by the `members.iter().any(...)` filter in the final
/// cell-assembly pass. Uses the same fold-chain fixture as claim 1 and checks span
/// accounting by content rather than by trusting row/column counts alone.
#[test]
fn split_rows_by_text_positions_fold_chain_drops_no_span_and_duplicates_none() {
    let spans = vec![
        create_test_span("Alice", 10.0, 180.0, 30.0, 0.0),
        create_test_span("30", 60.0, 180.0, 10.0, 0.0),
        create_test_span("continued", 10.0, 200.0, 40.0, 0.0),
        create_test_span("Bob", 10.0, 220.0, 30.0, 0.0),
        create_test_span("25", 60.0, 220.0, 10.0, 0.0),
    ];

    let row = TableRow {
        cells: vec![prose_cell("Alice continued Bob"), prose_cell("30 25")],
        is_header: false,
    };

    let row_cell_span_indices = vec![vec![vec![0, 2, 3], vec![1, 4]]];
    let config = TableDetectionConfig::strict();

    let result = split_rows_by_text_positions(vec![row], &row_cell_span_indices, &spans, &config);

    let mut seen_counts: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    for r in &result {
        for c in &r.cells {
            for word in c.text.split_whitespace() {
                *seen_counts.entry(word).or_insert(0) += 1;
            }
        }
    }
    for expected in ["Alice", "30", "continued", "Bob", "25"] {
        assert_eq!(
            seen_counts.get(expected).copied().unwrap_or(0),
            1,
            "span text {expected:?} must appear exactly once across all output cells, got {:?}",
            seen_counts.get(expected)
        );
    }
}
