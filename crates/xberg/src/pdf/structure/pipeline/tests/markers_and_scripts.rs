use super::*;

/// The cutover sits at MIN_CROSS_CELL_RUN_GLYPHS: below it whole cell words of different rows
/// carry a segment, at it only one row can.
#[test]
fn the_word_test_switches_from_table_to_row_at_eight_characters() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [vec!["Item", "10"], vec!["Qty", "20"], vec!["Unit", "30"]],
    )];
    let segments = vec![
        column_seg("Item Qty", 40.0, 60.0, 380.0),
        column_seg("Item Unit", 40.0, 60.0, 360.0),
    ];
    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["Item Unit".to_string()],
        "seven characters of cell words from two rows are carried; eight are not"
    );
}

/// The length is counted in characters: this Cyrillic segment is seven characters but fourteen
/// bytes, and counted in bytes it would take the row-only path and survive as a duplicate.
#[test]
fn a_short_non_ascii_segment_is_measured_in_characters() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [vec!["Итог", "1 200,00"], vec!["НДС", "240,00"]],
    )];
    let segments = vec![column_seg("Итог НДС", 40.0, 60.0, 380.0)];
    assert!(
        filter_segments_by_table_bboxes(segments, &coverage).is_empty(),
        "a seven-character segment of whole cell words is carried whatever its byte length"
    );
}

/// The shape measured on `test_documents/pdf_scanned/ordinance_2197_scanned.pdf`
/// (tesseract): the marker column is a separate block from the text column, so
/// every marker arrives as its own paragraph and the whole marker run precedes
/// the whole text run. Pairing must therefore be by baseline, not adjacency.
#[test]
fn detached_marker_column_is_reattached_to_the_body_sharing_its_baseline() {
    let segments = vec![
        column_seg("(a)", 72.0, 14.0, 700.0),
        column_seg("(b)", 72.0, 14.0, 660.0),
        column_seg("(c)", 72.0, 14.0, 620.0),
        column_seg("A ten foot wide minimum buffer along the lot line", 110.0, 300.0, 700.0),
        column_seg(
            "Ten foot wide minimum buffers along Lake Pointe Parkway",
            110.0,
            300.0,
            660.0,
        ),
        column_seg(
            "Required buffers may include the pedestrian walkway",
            110.0,
            300.0,
            620.0,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &gap_ys, &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        3,
        "each detached marker must be folded into the body line it shares a baseline with"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "(a) A ten foot wide minimum buffer along the lot line"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "(b) Ten foot wide minimum buffers along Lake Pointe Parkway"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[2]),
        "(c) Required buffers may include the pedestrian walkway"
    );
}

/// Reattachment is only worth anything if the body is then *classified* as a
/// list item; the marker text alone changes no downstream element kind.
#[test]
fn bodies_that_absorb_a_detached_marker_become_list_items() {
    let segments = vec![
        column_seg("(a)", 72.0, 14.0, 700.0),
        column_seg("(b)", 72.0, 14.0, 660.0),
        column_seg("(c)", 72.0, 14.0, 620.0),
        column_seg("A ten foot wide minimum buffer along the lot line", 110.0, 300.0, 700.0),
        column_seg(
            "Ten foot wide minimum buffers along Lake Pointe Parkway",
            110.0,
            300.0,
            660.0,
        ),
        column_seg(
            "Required buffers may include the pedestrian walkway",
            110.0,
            300.0,
            620.0,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &gap_ys, &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.iter().filter(|paragraph| paragraph.is_list_item).count(),
        3,
        "a body that absorbed its marker must classify as a list item"
    );
}

/// TASK #722 follow-up: a lone `*` and a bracketed integer `[N]` must NOT be
/// treated as detached list markers -- `*` is also a multiplication sign in
/// isolated math prose, and `[N]` is standard printed paragraph-number
/// notation (e.g. Jung's Collected Works), not a marker. The other three
/// marker families must keep reattaching exactly as before.
#[test]
fn ambiguous_detached_markers_are_excluded_while_unambiguous_ones_still_reattach() {
    let segments = vec![
        column_seg("*", 72.0, 14.0, 700.0),
        column_seg("[42]", 72.0, 20.0, 660.0),
        column_seg("-", 72.0, 14.0, 620.0),
        column_seg("(1)", 72.0, 14.0, 580.0),
        column_seg("1.", 72.0, 14.0, 540.0),
        column_seg(
            "A times B is a well known identity in group theory here",
            110.0,
            300.0,
            700.0,
        ),
        column_seg(
            "This paragraph number precedes ordinary book prose here",
            110.0,
            300.0,
            660.0,
        ),
        column_seg(
            "Dash marker prose gets folded into its own body text",
            110.0,
            300.0,
            620.0,
        ),
        column_seg(
            "Parenthesised marker prose gets folded into its own body",
            110.0,
            300.0,
            580.0,
        ),
        column_seg(
            "Numbered marker prose gets folded into its own body",
            110.0,
            300.0,
            540.0,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &gap_ys, &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        7,
        "the '*' and '[42]' markers must stay detached (2 extra paragraphs); the other three must reattach"
    );

    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert!(
        texts.iter().any(|text| text == "*"),
        "a lone '*' must remain its own paragraph, not fold into the math prose below it: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text == "[42]"),
        "a bracketed integer must remain its own paragraph, not fold into the following prose: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.starts_with("- Dash marker")),
        "a dash marker must still reattach to its body: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.starts_with("(1) Parenthesised marker")),
        "a parenthesised marker must still reattach to its body: {texts:?}"
    );
    assert!(
        texts.iter().any(|text| text.starts_with("1. Numbered marker")),
        "a '1.' marker must still reattach to its body: {texts:?}"
    );
}

/// #760: `DetachedMarkerFrame::OcrOnPage(270)` must accept the
/// marker/body pair whose geometry was measured on fixture `ordinance_2197`
/// (`/Rotate 270`, tesseract) -- marker `y=2378.0 h=65.0`, body `y=1324.0
/// h=933.0`, both at `font_size=30.0` (chosen so the tolerance,
/// `30.0 * DETACHED_MARKER_BASELINE_TOLERANCE_FONT_FACTOR`, is `18.0`, and
/// the max indent, `30.0 * DETACHED_MARKER_MAX_INDENT_FONT_FACTOR`, is
/// `180.0` -- both match the values reported against the fixture). `x`/
/// `width` are constructed, not measured, so the two segments' corrected-270
/// baseline (`x + width`) coincide (delta `0.0`), isolating the advance/
/// indent half of the fix: `frame.advance_extent()` gives marker
/// `(-2443.0, -2378.0)` and body `(-2257.0, -1324.0)`, so
/// `indent = body_left - marker_end = -2257.0 - (-2378.0) = 121.0`, within
/// `[-15.0, 180.0]`.
///
/// `DetachedMarkerFrame::Native` is, for an OCR segment, byte-for-byte the
/// pre-#760 behaviour (`upright_baseline()`/`upright_advance_extent()`
/// short-circuit on `rotation_degrees == 0.0` to the raw `baseline_y`/
/// `(x, x + width)` -- exactly what unfixed `accepts_detached_list_marker`
/// read, since it had no frame parameter at all). Against that frame this
/// same pair is REJECTED at the baseline gate: `|2378.0 - 1324.0| == 1054.0`
/// (within the 1049..1922 range measured on the real fixture) against a
/// tolerance of `18.0` -- the indent check is never reached.
#[test]
fn ocr_frame_270_accepts_the_measured_pair_that_the_native_frame_rejects() {
    let marker = ocr_raster_seg("(a)", 3317.0, 2378.0, 100.0, 65.0, 30.0);
    let body_segment = ocr_raster_seg("Buffer requirement", 3367.0, 1324.0, 50.0, 933.0, 30.0);
    let body = para(vec![line(vec![body_segment])]);

    assert!(
        !accepts_detached_list_marker(&body, &marker, DetachedMarkerFrame::Native),
        "Native frame must reject the pair: baseline delta 1054.0 exceeds tolerance 18.0"
    );
    assert!(
        accepts_detached_list_marker(&body, &marker, DetachedMarkerFrame::OcrOnPage(270)),
        "OcrOnPage(270) must accept the pair: baseline delta 0.0, indent 121.0 <= 180.0"
    );
}

/// #760: pins the exact corrected-frame values for a 270-rotated page, so a
/// future change to the formula shows up here directly rather than only
/// through the pass/fail outcome above.
#[test]
fn ocr_frame_270_baseline_and_advance_extent_match_the_measured_formula() {
    let marker = ocr_raster_seg("(a)", 3317.0, 2378.0, 100.0, 65.0, 30.0);
    let body_segment = ocr_raster_seg("Buffer requirement", 3367.0, 1324.0, 50.0, 933.0, 30.0);
    let frame = DetachedMarkerFrame::OcrOnPage(270);

    assert_eq!(frame.baseline(&marker), 3417.0, "far raster-x edge (x + width)");
    assert_eq!(frame.baseline(&body_segment), 3417.0, "far raster-x edge (x + width)");
    assert_eq!(
        frame.advance_extent(&marker),
        (-2443.0, -2378.0),
        "advance runs along -y; start is the FAR raster-y edge -(y + height)"
    );
    assert_eq!(
        frame.advance_extent(&body_segment),
        (-2257.0, -1324.0),
        "advance runs along -y; start is the FAR raster-y edge -(y + height)"
    );
}

/// #760: `180` is confirmed a no-op for the OCR rotation correction -- both
/// helpers on `DetachedMarkerFrame::OcrOnPage(180)` must read the same raw
/// fields as the unrotated default, matching `Native`'s behaviour for an
/// unrotated (`rotation_degrees == 0.0`) OCR segment exactly.
#[test]
fn ocr_frame_180_is_a_no_op() {
    let segment = ocr_raster_seg("text", 100.0, 700.0, 40.0, 10.0, 11.0);

    assert_eq!(
        DetachedMarkerFrame::OcrOnPage(180).baseline(&segment),
        DetachedMarkerFrame::Native.baseline(&segment)
    );
    assert_eq!(
        DetachedMarkerFrame::OcrOnPage(180).advance_extent(&segment),
        DetachedMarkerFrame::Native.advance_extent(&segment)
    );
}

/// Precision guard (passes with and without the reattachment pass). A bare
/// marker must not adopt an indented block on a *different* baseline: that is
/// an ordinary following paragraph, not the marker's own item text.
#[test]
fn a_bare_marker_does_not_adopt_a_block_on_another_baseline() {
    let segments = vec![
        column_seg("(a)", 72.0, 14.0, 700.0),
        column_seg(
            "An indented block that begins on the next line entirely",
            110.0,
            300.0,
            660.0,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &gap_ys, &TextRepairWitnesses::default());

    assert_eq!(paragraphs.len(), 2, "baseline agreement is what licenses reattachment");
    assert!(
        !paragraphs[1].is_list_item,
        "a block on its own baseline must not be turned into a list item"
    );
}

/// A bullet set in a larger symbol font sits on its first line's baseline. The text run beside it
/// is a smaller font on a baseline a fraction of a point off, which is the shape of a script run,
/// so the bullet was taken as the row's base and every later line of the item, a plain text line
/// of the same size as the first, read as a font change and broke the item after one line.
#[test]
fn a_list_item_wraps_onto_later_lines_though_its_bullet_is_set_larger() {
    let line = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x,
        y: baseline_y - font_size,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let segments = vec![
        line("\u{2022}", 60.0, 4.0, 12.0, 722.36),
        line(
            "The original use of the property must begin with",
            72.0,
            230.0,
            10.0,
            722.84,
        ),
        line(
            "you after April 11, 2005. Original use means the",
            72.0,
            230.0,
            10.0,
            711.34,
        ),
        line("first use to which the property is put.", 72.0, 180.0, 10.0, 699.84),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[(10.0, None)], &[]);

    assert_eq!(paragraphs.len(), 1, "the item stays one element: {paragraphs:?}");
    assert!(paragraphs[0].is_list_item);
    assert_eq!(paragraphs[0].lines.len(), 3, "the bullet shares the first printed line");
}

/// A bare label such as `(0)` reads as a list marker but is text: a smaller raised run beside it,
/// as on a chart axis, is its script, unlike the run beside a bullet glyph.
#[test]
fn a_bare_label_carries_a_script_run_but_a_bullet_glyph_does_not() {
    let run = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x,
        y: baseline_y - font_size,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let label = run("(0)", 100.0, 14.0, 12.0, 500.0);
    let bullet = run("\u{2022}", 100.0, 14.0, 12.0, 500.0);
    let script = run("i", 114.0, 3.0, 8.0, 498.0);
    assert!(ParagraphVisualRow::new(&label).carries_script(&script));
    assert!(!ParagraphVisualRow::new(&bullet).carries_script(&script));
}

/// A producer may draw a raised mark before the run it annotates. The reach a mark earns is
/// measured on the mark itself, so a lone digit must not borrow the base's advance -- a base is
/// always wide, and the wider 0.5em reach would let in a lone mark set for the 0.35em one.
#[test]
fn a_raised_mark_drawn_before_its_base_is_measured_by_its_own_advance() {
    let run = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x,
        y: baseline_y - font_size,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    // Word's ordinal rise: 0.38em, past a lone mark's 0.35em reach and inside the row's 0.5em.
    let base = run("Item", 100.0, 30.0, 12.0, 700.0);
    let mark = run("1", 130.0, 4.02, 8.04, 704.56);
    let early_mark = run("1", 100.0, 4.02, 8.04, 704.56);
    let early_base = run("Item", 104.0, 30.0, 12.0, 700.0);
    let suffix = run("nd", 100.0, 8.16, 8.04, 704.56);

    assert!(!is_script_run_of(&base, &mark), "a lone mark keeps the narrower reach");
    assert!(
        !is_script_run_of(&early_mark, &early_base),
        "the base's own advance must not buy the lone mark the wider reach"
    );
    assert!(
        is_script_run_of(&suffix, &early_base),
        "a multi-glyph run keeps the wider reach from either side of the pair"
    );
}

/// Word draws a bracket that spans a fraction above the body size, so the body-size text after it
/// is smaller than the bracket without being its exponent. A delimiter at the body size keeps its
/// script (`(a + b)^2`, `C_p()^T`).
#[test]
fn an_oversized_lone_bracket_does_not_base_a_body_size_script() {
    let run = |text: &str, font_size: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x: 0.0,
        y: 700.0 - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let body = run("when ", 10.92);
    let oversized = run("(", 15.29);
    let body_size_after = run("M", 12.03);
    let segments = [&body, &oversized, &body_size_after];
    assert!(
        is_oversized_bracket_base(&segments, 1, 2),
        "Word's oversized delimiter must not make body-size text its exponent"
    );
    assert!(is_lone_bracket(&oversized));

    let body_size_bracket = run("(", 12.03);
    let segments = [&run("when ", 12.03), &body_size_bracket, &body_size_after];
    assert!(
        !is_oversized_bracket_base(&segments, 1, 2),
        "a delimiter at the body size keeps its script"
    );

    let exponent = run("2", 7.02);
    let segments = [&body, &oversized, &exponent];
    assert!(
        !is_oversized_bracket_base(&segments, 1, 2),
        "a genuine exponent is smaller than the body"
    );
}

/// A delimiter drawn at most 5% above the body size is the body's own bracket; a larger one is
/// Word's stretchy delimiter. The bracket at 1.04 times the body keeps its script and the one at
/// 1.06 times does not.
#[test]
fn a_bracket_decides_oversized_by_the_five_percent_margin_over_the_body() {
    let run = |text: &str, font_size: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x: 0.0,
        y: 700.0 - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let body = run("when ", 12.0);
    let script = run("M", 12.0);
    let near = run("(", 12.48);
    let segments = [&body, &near, &script];
    assert!(
        !is_oversized_bracket_base(&segments, 1, 2),
        "a bracket 1.04 times the body is the body's own"
    );
    let over = run("(", 12.72);
    let segments = [&body, &over, &script];
    assert!(
        is_oversized_bracket_base(&segments, 1, 2),
        "a bracket 1.06 times the body is a stretchy delimiter"
    );
    let smaller = run("(", 10.0);
    let segments = [&body, &smaller, &script];
    assert!(
        !is_oversized_bracket_base(&segments, 1, 2),
        "a bracket smaller than its row's body is never oversized"
    );
}

/// The body size counts only the text on the bracket's own row: a larger run set rows away does
/// not stand in for the body.
#[test]
fn text_on_a_far_row_does_not_set_the_body_size_of_a_bracket() {
    let run = |text: &str, font_size: f32, baseline_y: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x: 0.0,
        y: baseline_y - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let body = run("when ", 12.0, 700.0);
    let oversized = run("(", 15.0, 700.0);
    let script = run("M", 12.0, 700.0);
    let far_heading = run("Appendix headings set large", 20.0, 600.0);
    let segments = [&far_heading, &body, &oversized, &script];
    assert!(
        is_oversized_bracket_base(&segments, 2, 3),
        "a heading 100 pt away must not outvote the row's body"
    );
}

/// Lone brackets set beside the text are not body text: three of them at the delimiter's size must
/// not outvote the one-letter body and make the delimiter its own body size.
#[test]
fn lone_brackets_on_a_row_do_not_set_its_body_size() {
    let run = |text: &str, font_size: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x: 0.0,
        y: 700.0 - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: 700.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let body = run("a", 12.0);
    let brackets = [run("(", 15.0), run("(", 15.0), run("(", 15.0)];
    let script = run("M", 12.0);
    let segments = [&body, &brackets[0], &brackets[1], &brackets[2], &script];
    assert!(
        is_oversized_bracket_base(&segments, 1, 4),
        "bracket glyphs must not count as the row's body text"
    );
}

/// The run nearest a body-size delimiter can be a subscript; the body size is the size that sets
/// most of the row's non-bracket text, so `(a_{i})^{2}` keeps its exponent.
#[test]
fn a_subscript_beside_a_bracket_does_not_make_it_oversized() {
    let run = |text: &str, font_size: f32, baseline_y: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x: 0.0,
        y: baseline_y - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let open = run("(", 12.0, 700.0);
    let body = run("a", 12.0, 700.0);
    let subscript = run("i", 6.0, 698.0);
    let close = run(")", 12.0, 700.0);
    let exponent = run("2", 7.0, 703.0);
    let segments = [&open, &body, &subscript, &close, &exponent];
    assert!(
        !is_oversized_bracket_base(&segments, 3, 4),
        "a 6 pt subscript must not make the 12 pt bracket oversized"
    );
}

/// A script cannot set the body size of the bracket it annotates: a multi-character exponent at a
/// smaller size must not outvote a one-character body. `(a)^{23}` keeps `)` as its base, and so
/// does `(a_{i})^{2}` when the subscript and the exponent are the same size.
#[test]
fn an_exponent_does_not_define_its_own_brackets_body_size() {
    let run = |text: &str, font_size: f32, baseline_y: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x: 0.0,
        y: baseline_y - font_size,
        width: 10.0,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let open = run("(", 12.0, 700.0);
    let body = run("a", 12.0, 700.0);
    let close = run(")", 12.0, 700.0);
    let two_character_exponent = run("23", 7.0, 703.0);
    let segments = [&open, &body, &close, &two_character_exponent];
    assert!(
        !is_oversized_bracket_base(&segments, 2, 3),
        "the 7 pt exponent must not make the 12 pt bracket oversized"
    );

    let subscript = run("i", 6.0, 698.0);
    let exponent = run("2", 6.0, 703.0);
    let segments = [&open, &body, &subscript, &close, &exponent];
    assert!(
        !is_oversized_bracket_base(&segments, 3, 4),
        "equal-sized scripts must not outweigh the body"
    );
}

/// A producer may draw an item's body before its bullet. The bullet then follows the body's
/// first line in segment order, was taken for the start of the next printed line, and made the
/// item's wrapped line a separate paragraph.
#[test]
fn a_bullet_drawn_after_its_body_still_leads_that_item() {
    let line = |text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x,
        y: baseline_y - font_size,
        width,
        height: font_size,
        font_size,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let segments = vec![
        line(
            "Basis adjustment for advanced manufacturing invest-",
            332.0,
            200.0,
            10.0,
            295.76,
        ),
        line("\u{2022}", 321.0, 4.0, 12.0, 295.28),
        line("ment credit property. See section 48D.", 332.0, 180.0, 10.0, 284.26),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[(10.0, None)], &[]);

    assert_eq!(paragraphs.len(), 1, "the item stays one element: {paragraphs:?}");
    assert!(paragraphs[0].is_list_item);
}

#[test]
fn native_paragraphs_retain_the_measured_zero_line_baseline() {
    let segments = vec![inline_seg("Native text at the page origin", 14.0, 0.0, false)];
    let paragraphs = segments_to_paragraphs(segments, &[(12.0, None)], &[], &TextRepairWitnesses::default());
    let [paragraph] = paragraphs.as_slice() else {
        panic!("one native paragraph: {paragraphs:?}");
    };
    let [line] = paragraph.lines.as_slice() else {
        panic!("one native line: {:?}", paragraph.lines);
    };
    assert_eq!(line.baseline_y, Some(0.0));
}

#[test]
fn issue_1560_reconstructs_jittered_table_fragments_as_one_x_ordered_line() {
    let mut article = inline_seg("700004", 68.279, 623.481, false);
    article.font_size = 8.6;
    article.height = 8.6;
    article.width = 35.0;
    let mut position = inline_seg("2", 50.0, 622.401, false);
    position.font_size = 8.6;
    position.height = 8.6;
    position.width = 5.0;
    let mut description = inline_seg("Fastening screw", 124.9, 622.401, false);
    description.font_size = 8.6;
    description.height = 8.6;
    description.width = 60.0;
    let mut next_row = inline_seg("3", 50.0, 610.0, false);
    next_row.font_size = 8.6;
    next_row.height = 8.6;

    let segments = [&article, &position, &description, &next_row];
    let lines = reconstruct_pdf_lines(&segments);

    assert_eq!(lines.len(), 2, "ordinary row leading must still split lines");
    assert_eq!(
        lines[0]
            .segments
            .iter()
            .map(|segment| segment.text.as_str())
            .collect::<Vec<_>>(),
        ["2", "700004", "Fastening screw"]
    );
    assert_eq!(lines[1].segments[0].text, "3");
}

#[test]
fn inline_bold_runs_stay_in_one_paragraph() {
    let segments = vec![
        inline_seg("plain", 10.0, 100.0, false),
        inline_seg("bold", 31.0, 100.0, true),
        inline_seg("tail", 52.0, 100.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraphs[0].lines.len(), 1);
    assert_eq!(paragraphs[0].lines[0].segments.len(), 3);
    assert!(paragraphs[0].lines[0].segments[1].is_bold);
    assert_eq!(paragraph_text(&paragraphs[0]), "plain bold tail");

    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    let element = &document.elements[0];
    let bold = element
        .annotations
        .iter()
        .find(|annotation| matches!(annotation.kind, crate::types::AnnotationKind::Bold))
        .expect("inline bold annotation should be preserved");
    assert_eq!(element.text, "plain bold tail");
    assert_eq!((bold.start, bold.end), (6, 10));
}

#[test]
fn same_baseline_font_size_transition_stays_in_one_paragraph() {
    let mut chapter_number = inline_seg("13.", 28.35, 803.043, false);
    chapter_number.width = 17.58;
    chapter_number.font_size = 14.0;
    let mut title = inline_seg("Productkaart vlgs. bijlage IV", 64.35, 803.043, false);
    title.width = 248.03;

    let paragraphs = blocks_to_paragraphs(vec![chapter_number, title], &[], &[]);

    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraph_text(&paragraphs[0]), "13. Productkaart vlgs. bijlage IV");
}

#[test]
fn distant_same_baseline_font_size_transition_remains_a_boundary() {
    let mut heading = inline_seg("Heading", 10.0, 100.0, false);
    heading.font_size = 14.0;
    let body = inline_seg("body", 100.0, 100.0, false);

    let paragraphs = blocks_to_paragraphs(vec![heading, body], &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraph_text(&paragraphs[0]), "Heading");
    assert_eq!(paragraph_text(&paragraphs[1]), "body");
}

#[test]
fn different_baseline_font_size_transition_remains_a_boundary() {
    let mut heading = inline_seg("Heading", 10.0, 100.0, false);
    heading.font_size = 14.0;
    let body = inline_seg("body", 10.0, 80.0, false);

    let paragraphs = blocks_to_paragraphs(vec![heading, body], &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraph_text(&paragraphs[0]), "Heading");
    assert_eq!(paragraph_text(&paragraphs[1]), "body");
}

#[test]
fn touching_smaller_run_continues_its_word_in_a_wrapped_paragraph() {
    let paragraphs = blocks_to_paragraphs(wrapped_paragraph_with_runs(253.77), &[], &[]);

    assert_eq!(texts_of(&paragraphs), ["After XOR with Rcon SU  BWO R D ()"]);
}

/// The shape of IRS p590b page 6's `59½`, drawn as `59`, a raised `1`, `/` and a smaller `2`,
/// inside a wrapped paragraph; synthetic geometry.
#[test]
fn fraction_drawn_in_two_sizes_stays_in_its_wrapped_paragraph() {
    let segments = vec![
        sized_seg(
            "a 10% additional tax applies before you reach age",
            40.0,
            112.0,
            220.0,
            10.0,
        ),
        sized_seg("59", 40.0, 100.0, 10.0, 10.0),
        sized_seg("1", 50.0, 103.0, 3.5, 7.0),
        sized_seg("/", 53.5, 100.0, 2.78, 10.0),
        sized_seg("2", 56.28, 100.0, 3.9, 7.0),
        sized_seg(". This is explained later.", 60.18, 100.0, 110.0, 10.0),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(
        texts_of(&paragraphs),
        ["a 10% additional tax applies before you reach age 59 1 / 2 . This is explained later."]
    );
}

/// A small-caps word ending a line: the full-size line after it is compared against the word's
/// first run, not against its small-caps tail.
#[test]
fn small_caps_word_ending_a_line_keeps_the_next_line_in_its_paragraph() {
    let segments = vec![
        sized_seg("After XOR with Rcon", 230.0, 143.55, 100.0, 9.96),
        sized_seg("SU", 242.41, 133.31, 11.36, 9.96),
        sized_seg(" BWO R D", 253.77, 133.31, 29.89, 7.97),
        sized_seg("Rcon with After", 230.0, 123.07, 80.0, 9.96),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(
        texts_of(&paragraphs),
        ["After XOR with Rcon SU  BWO R D Rcon with After"]
    );
}

/// The same word with its small-caps tail drawn as two runs (`BWO`, `RD`): the full-size line is
/// still compared against the paragraph's size, not against the tail (#3548).
#[test]
fn small_caps_tail_drawn_as_several_runs_keeps_the_next_line_in_its_paragraph() {
    let segments = vec![
        sized_seg("After XOR with Rcon", 230.0, 143.55, 100.0, 9.96),
        sized_seg("SU", 242.41, 133.31, 11.36, 9.96),
        sized_seg("BWO", 253.77, 133.31, 16.73, 7.97),
        sized_seg("RD", 270.5, 133.31, 11.15, 7.97),
        sized_seg("Rcon with After", 230.0, 123.07, 80.0, 9.96),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(texts_of(&paragraphs), ["After XOR with Rcon SU BWO RD Rcon with After"]);
}

/// A run ending in a space ends its word, so a size change after it stays a boundary: the
/// small-caps `BY` that starts where `ACRE), ` ends (fr-2025-04604-nofa page 5).
#[test]
fn smaller_run_after_a_run_ending_a_word_in_a_wrapped_paragraph_remains_a_boundary() {
    let mut segments = wrapped_paragraph_with_runs(253.77);
    segments.truncate(3);
    segments[1].text = "ACRE), ".to_string();
    segments[2].text = "BY".to_string();

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 2, "{paragraphs:?}");
}

#[test]
fn spaced_smaller_run_in_a_wrapped_paragraph_remains_a_boundary() {
    let mut segments = wrapped_paragraph_with_runs(259.0);
    segments.truncate(3);

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 2, "{paragraphs:?}");
}

/// A wrapped 24pt paragraph whose fragment is followed by 10pt text a word space away: the gap is
/// measured against the smaller size, so it is a word space and not a continuation.
#[test]
fn large_fragment_a_word_space_from_smaller_text_remains_a_boundary() {
    let segments = vec![
        sized_seg("A wrapped large", 40.0, 130.0, 150.0, 24.0),
        sized_seg("Title", 40.0, 100.0, 50.0, 24.0),
        sized_seg("body text", 93.0, 100.0, 45.0, 10.0),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(texts_of(&paragraphs), ["A wrapped large Title", "body text"]);
}

#[test]
fn dominant_size_counts_float_noise_as_one_size() {
    let body = sized_seg("abcd", 0.0, 100.0, 20.0, 9.96);
    let noisy_body = sized_seg("efgh", 20.0, 100.0, 20.0, 9.9599);
    let small_caps = sized_seg("ABCDEF", 40.0, 100.0, 24.0, 7.97);

    assert_eq!(dominant_font_size(&[&body, &noisy_body, &small_caps]), 9.96);
}

#[test]
fn dominant_size_tie_goes_to_the_first_size() {
    let body = sized_seg("abcd", 0.0, 100.0, 20.0, 9.96);
    let small_caps = sized_seg("EFGH", 20.0, 100.0, 16.0, 7.97);

    assert_eq!(dominant_font_size(&[&body, &small_caps]), 9.96);
}

#[test]
fn word_continuation_needs_one_baseline_and_one_role() {
    let word = sized_seg("SU", 242.41, 133.31, 11.36, 9.96);
    let tail = sized_seg(" BWO R D", 253.77, 133.31, 29.89, 7.97);
    assert!(continues_word_on_baseline(&word, &tail));

    let mut offset = tail.clone();
    offset.baseline_y += 0.8;
    offset.y += 0.8;
    assert!(!continues_word_on_baseline(&word, &offset));

    let mut heading = tail;
    heading.assigned_role = Some(2);
    assert!(!continues_word_on_baseline(&word, &heading));
}

/// Geometry taken from GH#1617's reproducer, where the base symbol is a span of its own.
#[test]
fn should_keep_a_subscript_with_a_base_symbol_that_is_its_own_span() {
    let mut base = inline_seg("P", 206.76, 662.768, false);
    base.width = 5.18;
    base.font_size = 11.59;
    base.height = 11.59;
    let mut subscript = inline_seg("rated", 211.92, 661.700, false);
    subscript.width = 12.99;
    subscript.font_size = 8.51;
    subscript.height = 8.51;

    let paragraphs = blocks_to_paragraphs(vec![base, subscript], &[], &[]);

    assert_eq!(paragraphs.len(), 1, "a subscript must not become its own element");
    assert_eq!(paragraph_text(&paragraphs[0]), "P rated");
}

/// GH#1617's other four pairs: the base glyph sits inside a single `TJ` row span whose kerning
/// spreads it across the column, so the subscript starts *within* the previous run's extent.
#[test]
fn should_keep_a_subscript_that_starts_inside_its_row_span() {
    let mut row = inline_seg("Geluidsniveau L dB", 59.28, 586.208, false);
    row.width = 340.0;
    row.font_size = 11.59;
    row.height = 11.59;
    let mut subscript = inline_seg("WA", 211.08, 585.579, false);
    subscript.width = 8.4;
    subscript.font_size = 7.34;
    subscript.height = 7.34;

    let paragraphs = blocks_to_paragraphs(vec![row, subscript], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        1,
        "a subscript inside its row span must not become its own element"
    );
    assert_eq!(paragraph_text(&paragraphs[0]), "Geluidsniveau L dB WA");
}

/// The predicate must not swallow a genuine wrapped line: a smaller run one full leading below
/// its predecessor is a new line, not a subscript.
#[test]
fn should_still_split_a_smaller_run_a_full_leading_below_its_predecessor() {
    let mut heading = inline_seg("Nominale warmteafgifte", 59.28, 662.768, false);
    heading.width = 129.06;
    heading.font_size = 11.59;
    heading.height = 11.59;
    let mut body = inline_seg("rated", 59.28, 648.860, false);
    body.width = 12.99;
    body.font_size = 8.51;
    body.height = 8.51;

    let paragraphs = blocks_to_paragraphs(vec![heading, body], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        2,
        "a full-leading drop is a line break, not a subscript"
    );
}

/// GH#4676: `dots.py` sets `a21 a22 · · · a2n` as separate 12 pt runs with 8 pt subscripts
/// three points lower. Returning from a subscript to the baseline must not make the following
/// middle-dot ellipsis a new list item; all three dots stay in the formula in both renderings.
#[test]
fn should_keep_a_middle_dot_ellipsis_in_a_subscripted_formula_row() {
    let mut segments = Vec::new();
    for (text, x, baseline, size, width) in [
        ("a", 100.0, 400.0, 12.0, 6.67),
        ("21", 107.0, 397.0, 8.0, 8.9),
        ("a", 129.0, 400.0, 12.0, 6.67),
        ("22", 136.0, 397.0, 8.0, 8.9),
        ("·", 158.0, 400.0, 12.0, 4.0),
        ("·", 172.0, 400.0, 12.0, 4.0),
        ("·", 186.0, 400.0, 12.0, 4.0),
        ("a", 200.0, 400.0, 12.0, 6.67),
        ("2n", 207.0, 397.0, 8.0, 8.9),
    ] {
        segments.push(sized_seg(text, x, baseline, width, size));
    }

    let paragraphs = segments_to_paragraphs(segments, &[], &[], &TextRepairWitnesses::default());
    assert_eq!(paragraphs.len(), 1);
    assert!(!paragraphs[0].is_list_item);

    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    let markdown = crate::rendering::render_markdown(&document);
    let plain = crate::rendering::render_plain(&document);
    assert_eq!(markdown.matches('·').count(), 3, "{markdown}");
    assert!(
        markdown.contains("a<sub>21</sub> a<sub>22</sub> · · · a<sub>2n</sub>"),
        "{markdown}"
    );
    assert!(!markdown.lines().any(|line| line.starts_with("- ·")), "{markdown}");
    assert_eq!(plain.matches('·').count(), 3, "{plain}");
}

/// A run after a subscript sits back on the paragraph's own baseline; the subscript must not
/// latch `current_is_single_visual_line` off and split it.
#[test]
fn should_keep_the_run_following_a_subscript_on_the_same_line() {
    let mut base = inline_seg("P", 206.76, 662.768, false);
    base.width = 5.18;
    base.font_size = 11.59;
    base.height = 11.59;
    let mut subscript = inline_seg("rated", 211.92, 661.700, false);
    subscript.width = 12.99;
    subscript.font_size = 8.51;
    subscript.height = 8.51;
    let mut unit = inline_seg("kW", 225.40, 662.768, false);
    unit.width = 13.37;
    unit.font_size = 11.59;
    unit.height = 11.59;

    let paragraphs = blocks_to_paragraphs(vec![base, subscript, unit], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        1,
        "the unit after a subscript must stay on the same line"
    );
    assert_eq!(paragraph_text(&paragraphs[0]), "P rated kW");
}

#[test]
fn should_keep_italic_symbols_when_assembling_the_native_nist_list() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents/pdf/regression_pages/nist-sp800-22r1a-p32.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("read {path:?}: {error}"));
    let mut native = crate::pdf::native::NativeDocument::open_bytes(&bytes).expect("genuine NIST page parses");
    let (mut pages, _) = crate::pdf::native::hierarchy::extract_all_segments(
        &mut native,
        crate::pdf::native::hierarchy::ArtifactRetention::default(),
    )
    .expect("native NIST segments");
    assert_eq!(pages.len(), 1);
    let segments: Vec<_> = pages
        .remove(0)
        .into_iter()
        .filter(|segment| (80.0..105.0).contains(&segment.upright_baseline()))
        .collect();
    assert!(segments.iter().any(|segment| segment.text.contains("bit segments")));
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    let bodies: Vec<_> = document
        .elements
        .iter()
        .filter(|element| element.text.contains("bit segments"))
        .collect();
    assert_eq!(bodies.len(), 1);
    let italic: Vec<_> = bodies[0]
        .annotations
        .iter()
        .filter(|annotation| annotation.kind == crate::types::AnnotationKind::Italic)
        .map(|annotation| bodies[0].text[annotation.start as usize..annotation.end as usize].trim())
        .collect();
    assert_eq!(italic, ["M", "Q", "M", "Q", "Q"]);
}

#[test]
fn should_keep_the_genuine_native_actuator_paragraph_together() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test_documents/pdf/regression_pages/arxiv-2403.01333v1-p5.pdf");
    let bytes = std::fs::read(&path).unwrap_or_else(|error| panic!("read {path:?}: {error}"));
    let mut native = crate::pdf::native::NativeDocument::open_bytes(&bytes).expect("genuine actuator PDF parses");
    let (mut pages, _) = crate::pdf::native::hierarchy::extract_all_segments(
        &mut native,
        crate::pdf::native::hierarchy::ArtifactRetention::default(),
    )
    .expect("native actuator segments");
    assert_eq!(pages.len(), 1);
    let segments: Vec<_> = pages
        .remove(0)
        .into_iter()
        .filter(|segment| segment.x < 305.0 && (110.0..210.0).contains(&segment.upright_baseline()))
        .collect();
    assert!(segments.iter().any(|segment| segment.text.contains("Table")));
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let paragraphs: Vec<_> = paragraphs
        .iter()
        .filter(|paragraph| paragraph_text(paragraph).contains("Table 1"))
        .collect();
    assert_eq!(paragraphs.len(), 1);
    assert_eq!(
        paragraph_text(paragraphs[0]).matches("This discrepancy arises").count(),
        1
    );
}

#[test]
fn should_reject_nonfinite_script_row_widths() {
    let base = inline_seg("H", 10.0, 100.0, false);
    let script = SegmentData {
        font_size: 8.0,
        height: 8.0,
        width: 4.0,
        ..inline_seg("2", 18.0, 97.0, false)
    };
    assert!(ParagraphVisualRow::new(&base).carries_script(&script));
    for width in [f32::NAN, f32::INFINITY, -1.0] {
        let invalid_base = SegmentData { width, ..base.clone() };
        assert!(!ParagraphVisualRow::new(&invalid_base).carries_script(&script));
        let invalid_script = SegmentData {
            width,
            ..script.clone()
        };
        assert!(!ParagraphVisualRow::new(&base).carries_script(&invalid_script));
    }
}

#[test]
fn should_keep_a_bold_wrapped_paragraph_after_a_plain_script() {
    let mut base = inline_seg("The bold paragraph", 48.0, 170.0, true);
    base.width = 220.0;
    let mut row = inline_seg("continues with H", 48.0, 158.0, true);
    row.width = 120.0;
    let script = SegmentData {
        font_size: 8.0,
        height: 8.0,
        width: 4.0,
        ..inline_seg("2", 165.0, 155.0, false)
    };
    let tail = inline_seg("and retains its prose", 48.0, 146.0, true);
    let paragraphs = blocks_to_paragraphs(vec![base, row, script, tail], &[], &[]);
    assert_eq!(
        paragraphs.len(),
        1,
        "script style must not split the following body row"
    );
}

#[test]
fn should_keep_a_script_when_its_base_precedes_the_attachment_lookback() {
    let body = |text: &str, x, baseline| SegmentData {
        font_size: 10.0,
        height: 10.0,
        width: 8.0,
        ..inline_seg(text, x, baseline, false)
    };
    let mut segments = vec![body("A wrapped paragraph", 48.0, 170.0), body("H", 48.0, 158.0)];
    for index in 0..=SCRIPT_RUN_BASE_LOOKBACK {
        segments.push(body("word", 60.0 + index as f32 * 15.0, 158.0));
    }
    segments.push(SegmentData {
        font_size: 7.0,
        height: 7.0,
        width: 4.0,
        ..inline_seg("2", 55.0, 155.0, false)
    });
    segments.push(body("continues on the next row", 48.0, 146.0));

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(
        paragraphs.len(),
        1,
        "the printed row must survive a late script beyond the lookback"
    );
    assert_eq!(
        paragraph_text(&paragraphs[0])
            .matches("continues on the next row")
            .count(),
        1
    );
}

#[test]
fn should_keep_a_wrapped_paragraph_when_a_line_ends_with_a_subscript() {
    let mut first = inline_seg("The actuator rate resulting", 48.96, 170.0, false);
    first.width = 250.0;
    first.font_size = 10.0;
    first.height = 10.0;
    let mut second = inline_seg("from H formulation is lower than that from", 48.96, 158.0, false);
    second.width = 250.0;
    second.font_size = 10.0;
    second.height = 10.0;
    let mut subscript = inline_seg("2", 81.0, 155.0, false);
    subscript.width = 4.0;
    subscript.font_size = 7.0;
    subscript.height = 7.0;
    let mut continuation = inline_seg("the other formulation.", 48.96, 146.0, false);
    continuation.width = 130.0;
    continuation.font_size = 10.0;
    continuation.height = 10.0;

    let paragraphs = blocks_to_paragraphs(vec![first, second, subscript, continuation], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        1,
        "a terminal script must not split a wrapped paragraph"
    );
    assert_eq!(
        paragraph_text(&paragraphs[0]),
        "The actuator rate resulting from H formulation is lower than that from 2 the other formulation."
    );
}

#[test]
fn inline_typographic_dash_does_not_split_a_paragraph() {
    let segments = vec![
        inline_seg("Figures 6", 10.0, 100.0, false),
        inline_seg("– 8 show the results", 31.0, 100.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 1);
    assert!(!paragraphs[0].is_list_item);
}

#[test]
fn typographic_dash_on_a_new_line_still_starts_a_list() {
    let segments = vec![
        inline_seg("Introduction", 10.0, 100.0, false),
        inline_seg("– first item", 10.0, 80.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert!(paragraphs[1].is_list_item);
}

#[test]
fn split_typographic_dash_and_same_line_body_stay_a_list() {
    let segments = vec![
        inline_seg("Introduction", 10.0, 100.0, false),
        inline_seg("–", 10.0, 80.0, false),
        inline_seg("quoted body", 31.0, 80.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert!(paragraphs[1].is_list_item);
}

#[test]
fn split_typographic_dash_and_different_line_body_are_not_a_list() {
    let segments = vec![
        inline_seg("Figures 6", 10.0, 100.0, false),
        inline_seg("– ", 31.0, 100.0, false),
        inline_seg("8 show the results", 10.0, 80.0, false),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert!(paragraphs.iter().all(|paragraph| !paragraph.is_list_item));
}

#[test]
fn cross_line_bold_transition_remains_a_boundary() {
    let segments = vec![
        inline_seg("Heading", 10.0, 100.0, true),
        inline_seg("body", 10.0, 80.0, false),
    ];

    assert_eq!(blocks_to_paragraphs(segments, &[], &[]).len(), 2);
}

#[test]
fn tagged_heading_and_body_stay_separate_on_the_same_line() {
    let mut heading = inline_seg("Heading", 10.0, 100.0, true);
    heading.assigned_role = Some(1);
    let body = inline_seg("body", 31.0, 100.0, false);

    let paragraphs = blocks_to_paragraphs(vec![heading, body], &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraph_text(&paragraphs[0]), "Heading");
    assert_eq!(paragraphs[0].heading_level, Some(1));
    assert_eq!(paragraph_text(&paragraphs[1]), "body");
    assert_eq!(paragraphs[1].heading_level, None);
}

#[test]
fn different_tagged_heading_levels_stay_separate_on_the_same_line() {
    let mut first = inline_seg("First", 10.0, 100.0, true);
    first.assigned_role = Some(1);
    let mut second = inline_seg("Second", 31.0, 100.0, false);
    second.assigned_role = Some(2);

    let paragraphs = blocks_to_paragraphs(vec![first, second], &[], &[]);

    assert_eq!(paragraphs.len(), 2);
    assert_eq!(paragraph_text(&paragraphs[0]), "First");
    assert_eq!(paragraphs[0].heading_level, Some(1));
    assert_eq!(paragraph_text(&paragraphs[1]), "Second");
    assert_eq!(paragraphs[1].heading_level, Some(2));
}

#[test]
fn same_tagged_heading_role_keeps_inline_style_transitions_together() {
    let mut first = inline_seg("First", 10.0, 100.0, true);
    first.assigned_role = Some(1);
    let mut second = inline_seg("Second", 31.0, 100.0, false);
    second.assigned_role = Some(1);

    let paragraphs = blocks_to_paragraphs(vec![first, second], &[], &[]);

    assert_eq!(paragraphs.len(), 1);
    assert_eq!(paragraph_text(&paragraphs[0]), "First Second");
    assert_eq!(paragraphs[0].heading_level, Some(1));
}

#[test]
fn distant_same_line_bold_transition_remains_a_boundary() {
    let segments = vec![
        inline_seg("left", 10.0, 100.0, false),
        inline_seg("right", 100.0, 100.0, true),
    ];

    assert_eq!(blocks_to_paragraphs(segments, &[], &[]).len(), 2);
}

#[test]
fn overlapping_or_reverse_bold_transition_remains_a_boundary() {
    let overlapping = vec![
        inline_seg("first", 30.0, 100.0, false),
        inline_seg("second", 40.0, 100.0, true),
    ];
    let reversed = vec![
        inline_seg("first", 30.0, 100.0, false),
        inline_seg("second", 5.0, 100.0, true),
    ];

    assert_eq!(blocks_to_paragraphs(overlapping, &[], &[]).len(), 2);
    assert_eq!(blocks_to_paragraphs(reversed, &[], &[]).len(), 2);
}

#[test]
fn slight_metric_overlap_is_still_inline() {
    let segments = vec![
        inline_seg("plain", 30.0, 100.0, false),
        inline_seg("bold", 49.0, 100.0, true),
    ];

    assert_eq!(blocks_to_paragraphs(segments, &[], &[]).len(), 1);
}

#[test]
fn invalid_inline_geometry_remains_a_boundary() {
    let plain = inline_seg("plain", 10.0, 100.0, false);
    let mut zero_font = inline_seg("bold", 31.0, 100.0, true);
    zero_font.font_size = 0.0;
    let mut non_finite_x = inline_seg("bold", 31.0, 100.0, true);
    non_finite_x.x = f32::NAN;
    let mut non_finite_baseline = inline_seg("bold", 31.0, 100.0, true);
    non_finite_baseline.baseline_y = f32::NAN;

    assert_eq!(blocks_to_paragraphs(vec![plain.clone(), zero_font], &[], &[]).len(), 2);
    assert_eq!(
        blocks_to_paragraphs(vec![plain.clone(), non_finite_x], &[], &[]).len(),
        2
    );
    assert_eq!(
        blocks_to_paragraphs(vec![plain, non_finite_baseline], &[], &[]).len(),
        2
    );
}

#[test]
fn later_line_inline_style_transition_does_not_absorb_prior_lines() {
    let segments = vec![
        inline_seg("first line", 10.0, 120.0, false),
        inline_seg("plain", 10.0, 100.0, false),
        inline_seg("bold", 31.0, 100.0, true),
    ];

    assert_eq!(blocks_to_paragraphs(segments, &[], &[]).len(), 2);
}

#[test]
fn monospace_style_transition_remains_a_boundary() {
    let mut plain = inline_seg("let value =", 10.0, 100.0, false);
    plain.is_monospace = true;
    let mut bold = inline_seg("42", 31.0, 100.0, true);
    bold.is_monospace = true;

    assert_eq!(blocks_to_paragraphs(vec![plain, bold], &[], &[]).len(), 2);
}

/// GH#1611: a two-word numbered heading fell below the bold-heading word-count
/// floor, so it was never promoted. It stayed a plain bold paragraph, and a RUN of
/// them coalesced into a single bold line in the rendered markdown while the
/// element stream still showed them apart. The keyword form cleared the floor only
/// by contributing a third word -- nothing else about the two lines differed.
#[test]
fn a_two_word_numbered_heading_is_a_bold_heading_candidate() {
    let keyword = body_size_paragraph_with_bbox("ARTIKEL 3. PRIJZEN", true, None, (72.0, 700.0, 260.0, 712.0));
    let bare = body_size_paragraph_with_bbox("3. PRIJZEN", true, None, (72.0, 700.0, 200.0, 712.0));

    assert!(
        is_body_size_bold_heading_candidate(&keyword, 12.0),
        "the three-word keyword form was already a candidate"
    );
    assert!(
        is_body_size_bold_heading_candidate(&bare, 12.0),
        "a numbered section heading carries its own evidence and must not need a third word"
    );
}

/// 2026-14578 sets `§ 217.91 Effective dates.` in 8pt bold over its 9pt body. The section
/// symbol admits a bold title a little under the body size; without it, or further under,
/// a smaller bold line stays a label.
#[test]
fn a_section_symbol_title_set_under_the_body_is_a_bold_heading_candidate() {
    let set_at = |text: &str, size: f32| {
        let mut paragraph = body_size_paragraph_with_bbox(text, true, None, (45.0, 700.0, 145.0, 708.0));
        paragraph.dominant_font_size = size;
        paragraph
    };
    assert!(is_body_size_bold_heading_candidate(
        &set_at("§ 217.91 Effective dates.", 10.5),
        12.0
    ));
    assert!(!is_body_size_bold_heading_candidate(
        &set_at("Effective dates of this rule", 10.5),
        12.0
    ));
    assert!(!is_body_size_bold_heading_candidate(
        &set_at("§ 217.91 Effective dates.", 9.0),
        12.0
    ));
}

/// The floor this exempts is still load-bearing for everything else: a short bold
/// fragment with no numbering is emphasis or a label, not a heading.
#[test]
fn a_two_word_unnumbered_bold_fragment_is_not_a_heading_candidate() {
    let fragment = body_size_paragraph_with_bbox("Note well", true, None, (72.0, 700.0, 160.0, 712.0));
    assert!(
        !is_body_size_bold_heading_candidate(&fragment, 12.0),
        "an unnumbered two-word bold fragment must stay below the heading floor"
    );
}

/// 2026-14578: a 10pt running-head tier sits under the heading ratio, so it is the
/// first non-heading entry of the descending map, yet the 9pt cluster carries the body.
#[test]
fn body_cluster_font_size_picks_the_non_heading_cluster_carrying_the_most_text() {
    let heading_map = vec![(10.1, None), (8.9, None), (6.2, None)];
    let pages = vec![vec![
        seg_heuristic("Federal Register / Vol. 91, No. 137", 10.0, 760.0),
        seg_heuristic(&"ordinary body text ".repeat(40), 9.0, 700.0),
        seg_heuristic("Legal Authority for the Action", 9.0, 650.0),
        seg_heuristic("1 A footnote.", 6.0, 40.0),
    ]];
    assert_eq!(body_cluster_font_size(&heading_map, &pages), Some(8.9));

    let heading_heavy_map = vec![(14.0, Some(1)), (9.0, None)];
    let heading_heavy = vec![vec![
        seg_heuristic(&"Display title ".repeat(50), 14.0, 700.0),
        seg_heuristic("short body", 9.0, 650.0),
    ]];
    assert_eq!(
        body_cluster_font_size(&heading_heavy_map, &heading_heavy),
        Some(9.0),
        "a heading cluster is never the body, however much text it carries"
    );

    assert_eq!(body_cluster_font_size(&heading_map, &[]), None);
}

fn frame_segment(text: &str, x: f32, width: f32, font_size: f32, baseline_y: f32, vertical: bool) -> SegmentData {
    let mut segment = seg(text, x, width);
    segment.font_size = font_size;
    segment.height = font_size;
    segment.baseline_y = baseline_y;
    segment.y = baseline_y - font_size;
    segment.vertical_writing = vertical;
    segment
}

#[test]
fn vertical_writing_runs_are_not_script_or_inline_frame_relatives() {
    let base = frame_segment("x", 100.0, 6.0, 10.0, 700.0, false);
    let script_close = frame_segment("i", 106.0, 3.0, 5.0, 700.5, true);
    assert!(!is_script_run_of(&base, &script_close));
    assert!(!is_inline_style_transition(true, &base, &script_close, 0.5));
    assert!(!continues_word_on_baseline(&base, &script_close));

    let script_edge = frame_segment("i", 106.0, 3.0, 5.0, 702.0, true);
    assert!(!is_edge_placed(&base, &script_edge));

    let horizontal_script = frame_segment("i", 106.0, 3.0, 5.0, 702.0, false);
    let vertical_next = frame_segment("j", 109.0, 3.0, 5.0, 702.0, true);
    assert!(!opens_script_stack(&base, &horizontal_script, &vertical_next));
    assert!(!abuts_script_run(&horizontal_script, &vertical_next));
}

#[test]
fn pdf_line_spans_do_not_group_horizontal_and_vertical_runs() {
    let horizontal = frame_segment("H", 100.0, 10.0, 10.0, 700.0, false);
    let vertical = frame_segment("V", 120.0, 10.0, 10.0, 700.0, true);
    let spans = pdf_line_spans(&[&horizontal, &vertical]);
    assert_eq!(spans.len(), 2, "different writing frames are different visual lines");
}

#[test]
fn visual_row_and_script_stack_ignore_another_writing_frame() {
    let base = frame_segment("H", 100.0, 60.0, 10.0, 700.0, false);
    let vertical_script = frame_segment("i", 106.0, 3.0, 5.0, 702.0, true);
    assert!(!ParagraphVisualRow::new(&base).carries_script(&vertical_script));
    assert!(script_stack_members(&[&base, &vertical_script], 0).is_empty());
}

/// Extracted PDF text keeps a space after a ligature: the extractor placed it from
/// glyph geometry or the author wrote it (#2322).
///
/// Neutralisation that must break this test: pass `true` for `absorb_space` in
/// `fused_text_repairs` regardless of `witnesses.ocr_text`.
#[test]
fn extracted_pdf_text_keeps_the_space_after_a_ligature() {
    assert_eq!(
        ligature_space_text("sta\u{FB00} only and \u{FB01} nal", false),
        "staff only and fi nal"
    );
}

/// A geometry-joined ligature stays joined: there is no space to keep or remove.
#[test]
fn extracted_pdf_text_with_a_tight_ligature_stays_joined() {
    assert_eq!(
        ligature_space_text("di\u{FB00}erent de\u{FB01}nes", false),
        "different defines"
    );
}
