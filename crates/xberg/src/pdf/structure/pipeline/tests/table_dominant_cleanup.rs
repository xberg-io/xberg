use super::*;

/// OCR places no glyph geometry, so a ligature emitted as its own word is rejoined.
///
/// Neutralisation that must break this test: ignore `ocr_text` in `fused_text_repairs`.
#[cfg(feature = "ocr-pipeline")]
#[test]
fn ocr_segments_rejoin_a_ligature_emitted_as_its_own_word() {
    let mut paragraph = para_with_font_size(12.0);
    paragraph.lines = vec![line(vec![seg("the \u{FB01} eld of \u{FB02} owers", 72.0, 200.0)])];
    let pages = crate::pdf::structure::adapters::segments_from_ocr_pages(&[vec![paragraph]]);
    assert!(pages[0].iter().any(|segment| segment.text.contains('\u{FB01}')));
    let document = ligature_space_document(pages, true);
    let text = document
        .elements
        .iter()
        .map(|e| e.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(text, "the field of flowers");
}

#[test]
fn table_dominant_page_removes_spill_but_preserves_annotations() {
    let mut heading = outline_heading("Decorative title", 1);
    heading.block_bbox = Some((10.0, 650.0, 200.0, 680.0));
    let mut spill =
        outline_para("AB Carval Euro CLO Series Class D three month EURIBOR at 3.75 percent 02/15/37 2,350");
    spill.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut short_prose = outline_para("Rates shown are unaudited.");
    short_prose.block_bbox = Some((10.0, 300.0, 250.0, 320.0));
    let expected_side_prose = "This explanatory sidebar remains because it sits entirely beside the detected table despite sharing its vertical band.";
    let mut side_prose = outline_para(expected_side_prose);
    side_prose.block_bbox = Some((520.0, 300.0, 700.0, 340.0));
    let mut note = outline_para("Note: values are unaudited");
    note.block_bbox = Some((10.0, 250.0, 250.0, 270.0));
    let mut caption = outline_para("Source: annual filing");
    caption.layout_class = Some(LayoutHintClass::Caption);
    caption.block_bbox = Some((10.0, 200.0, 250.0, 220.0));
    let mut pages = vec![vec![heading, spill, short_prose, side_prose, note, caption]];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS,
        "AB Carval Euro CLO Series Class D three month EURIBOR at 3.75 percent 02/15/37 2,350",
    )];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert_eq!(pages[0].len(), 5);
    assert_eq!(paragraph_text_raw(&pages[0][0]), "Decorative title");
    assert_eq!(paragraph_text_raw(&pages[0][1]), "Rates shown are unaudited.");
    assert_eq!(paragraph_text_raw(&pages[0][2]), expected_side_prose);
    assert_eq!(paragraph_text_raw(&pages[0][3]), "Note: values are unaudited");
    assert_eq!(paragraph_text_raw(&pages[0][4]), "Source: annual filing");
}

#[test]
fn table_dominant_cleanup_keeps_a_paragraph_whose_words_no_table_holds() {
    let header = "Single, head of household, or qualifying surviving spouse and you have \
                  Married filing jointly and you have";
    let mut paragraph = outline_para(header);
    paragraph.block_bbox = Some((10.0, 640.0, 490.0, 690.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS,
        "44,000 44,050 0 808 2,473 3,343 0 1,914 3,931 4,801",
    )];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert_eq!(
        pages[0].len(),
        1,
        "a column header that no table cell holds was removed"
    );
    assert_eq!(paragraph_text_raw(&pages[0][0]), header);
}

#[test]
fn table_dominant_cleanup_keeps_a_paragraph_when_only_some_of_its_words_are_in_a_table() {
    let text = "44,000 44,050 808 2,473 3,343 1,914 3,931 4,801 Header";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 640.0, 490.0, 690.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS,
        "44,000 44,050 0 808 2,473 3,343 0 1,914 3,931 4,801",
    )];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert_eq!(
        pages[0].len(),
        1,
        "a paragraph with one word no table holds was removed"
    );
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_same_table_spill_preserves_words_held_only_by_a_disjoint_table() {
    let text = "2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let overlapping = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    let disjoint = crate::types::Table {
        bounding_box: Some(crate::types::BoundingBox {
            x0: 520.0,
            y0: 100.0,
            x1: 700.0,
            y1: 700.0,
        }),
        ..table_with_body_rows(1, text)
    };

    suppress_table_dominant_paragraph_spill(&mut pages, &[overlapping, disjoint], &[]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_same_table_spill_preserves_words_held_only_by_an_unlocated_table() {
    let text = "2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let overlapping = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    let unlocated = crate::types::Table {
        bounding_box: None,
        ..table_with_body_rows(1, text)
    };

    suppress_table_dominant_paragraph_spill(&mut pages, &[overlapping, unlocated], &[]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_same_table_spill_preserves_a_repeated_word_missing_from_the_table() {
    let text = "2,350 2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let mut overlapping = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    overlapping.cells[1][0] = "2,350 3.75".to_string();

    suppress_table_dominant_paragraph_spill(&mut pages, &[overlapping], &[]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_same_table_spill_is_removed_when_the_overlapping_table_holds_each_occurrence() {
    let text = "2,350 2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let mut overlapping = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    overlapping.cells[1][0] = text.to_string();

    suppress_table_dominant_paragraph_spill(&mut pages, &[overlapping], &[]);

    assert!(pages[0].is_empty(), "the overlapping table holds every occurrence");
}

#[test]
fn table_dominant_cleanup_keeps_a_paragraph_beside_the_table_whose_words_the_table_holds() {
    let text = "2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((520.0, 300.0, 700.0, 340.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, text)];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert_eq!(pages[0].len(), 1, "a paragraph outside every table box was removed");
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_cleanup_removes_a_short_marker_with_fewer_than_five_letters() {
    let mut paragraph = outline_para("Tot");
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "Tot 12 34")];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert!(pages[0].is_empty(), "a short marker that the table holds was kept");
}

#[test]
fn table_dominant_cleanup_removes_a_short_row_with_as_many_digits_as_letters() {
    let mut paragraph = outline_para("Lines 12345");
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "Lines 12345 7")];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert!(pages[0].is_empty(), "a short numeric row that the table holds was kept");
}

#[test]
fn table_dominant_cleanup_skips_a_page_whose_tables_hold_too_small_a_share_of_the_text() {
    let text = "1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1 1";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![paragraph]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "1")];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert_eq!(pages[0].len(), 1, "the cleanup ran on a page that is not mostly table");
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}

#[test]
fn table_dominant_cleanup_preserves_mixed_prose_pages() {
    let prose = "This explanatory paragraph is intentionally much longer than the compact table values. ".repeat(12);
    let mut pages = vec![vec![outline_para(&prose)]];
    let tables = vec![table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "1")];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), prose);
}

#[test]
fn table_dominant_cleanup_requires_minimum_body_rows() {
    let mut pages = vec![vec![outline_heading("Keep this title", 1)]];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS - 1,
        "long-table-value-1234567890",
    )];

    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), "Keep this title");
}

#[cfg(feature = "layout-detection")]
#[test]
fn deferred_layout_caption_survives_table_dominant_cleanup() {
    let caption_text = "2024 2025 2026 2027 2028 2029 2030 2031 2032 2033 2034 2035 2036";
    let mut caption = outline_para(caption_text);
    caption.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut pages = vec![vec![caption]];
    let hints = vec![LayoutHint {
        class_name: LayoutHintClass::Caption,
        confidence: 0.99,
        left: 0.0,
        bottom: 340.0,
        right: 500.0,
        top: 400.0,
    }];
    let tables = vec![table_with_body_rows(
        TABLE_DOMINANT_MIN_BODY_ROWS,
        "long-table-value-1234567890-long-table-value-1234567890-long-table-value-1234567890",
    )];

    crate::pdf::structure::layout_classify::annotate_layout_classes(&mut pages[0], &hints, 0.5, 0.2);
    suppress_table_dominant_paragraph_spill(&mut pages, &tables, &[]);

    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), caption_text);
    assert_eq!(pages[0][0].layout_class, Some(LayoutHintClass::Caption));
}

#[test]
fn final_heading_compaction_changes_rendered_markdown_levels() {
    let mut pages = vec![vec![
        outline_heading("Title", 1),
        outline_heading("Section", 3),
        outline_heading("Subsection", 4),
        outline_para("Body text"),
    ]];

    compact_final_heading_hierarchy(&mut pages);
    let document =
        crate::pdf::structure::assembly::assemble_internal_document(pages, &[], None, &[], &Default::default());
    let markdown = crate::rendering::render_markdown(&document);
    let headings = markdown
        .lines()
        .filter(|line| line.starts_with('#'))
        .collect::<Vec<_>>();

    assert_eq!(headings, ["# Title", "## Section", "### Subsection"]);
    assert!(markdown.find("# Title").unwrap() < markdown.find("Body text").unwrap());
}

#[test]
fn final_heading_compaction_is_conservatively_gated() {
    let cases = [
        vec![Some(1), Some(1), Some(3)],
        vec![Some(1), Some(2), Some(3), Some(5)],
        vec![Some(1), None],
        vec![Some(3), None],
    ];

    for expected in cases {
        let mut pages = vec![
            expected
                .iter()
                .enumerate()
                .map(|(index, level)| {
                    let mut paragraph = outline_para(&format!("Block {index}"));
                    paragraph.heading_level = *level;
                    paragraph
                })
                .collect::<Vec<_>>(),
        ];

        compact_final_heading_hierarchy(&mut pages);

        let actual = pages[0]
            .iter()
            .map(|paragraph| paragraph.heading_level)
            .collect::<Vec<_>>();
        assert_eq!(actual, expected);
    }
}

/// Regression test for xberg-io/xberg#1301 (mode a): a colon-introduced,
/// semicolon-delimited run-in list with no distinguishing indentation or
/// line break — exactly how it is rendered from unstyled HTML — is split
/// into a lead paragraph plus one list item per clause.
#[test]
fn run_in_colon_semicolon_list_is_split_into_lead_and_items() {
    let text = "Article 1. The management board is authorised to exclude subscription rights: \
to exclude fractional amounts from the shareholders' subscription right; \
where the new shares are issued against cash contributions at market price;";
    let mut pages = vec![vec![outline_para(text)]];

    split_colon_semicolon_run_in_lists(&mut pages);

    assert_eq!(pages[0].len(), 3, "lead paragraph + 2 list items");
    assert!(!pages[0][0].is_list_item);
    assert!(
        pages[0][0].text.ends_with("authorised to exclude subscription rights:"),
        "lead keeps everything up to and including the anchor colon: {}",
        pages[0][0].text
    );
    assert!(pages[0][1].is_list_item);
    assert_eq!(
        pages[0][1].text,
        "to exclude fractional amounts from the shareholders' subscription right;"
    );
    assert!(pages[0][2].is_list_item);
    assert_eq!(
        pages[0][2].text,
        "where the new shares are issued against cash contributions at market price;"
    );
}

#[test]
fn run_in_list_split_requires_at_least_two_clauses() {
    let mut pages = vec![vec![outline_para("Note: see the appendix for full details.")]];

    split_colon_semicolon_run_in_lists(&mut pages);

    assert_eq!(
        pages[0].len(),
        1,
        "a single clause after the colon is not an enumeration"
    );
    assert!(!pages[0][0].is_list_item);
}

#[test]
fn run_in_list_split_leaves_unrelated_paragraphs_untouched_and_in_order() {
    let list_text = "The board is authorised to exclude rights: to exclude fractional amounts; \
where new shares are issued;";
    let decoy = "- a bare dash-prefixed clause outside a list, unit #06-18 Tower 2, Singapore.";
    let mut pages = vec![vec![outline_para(list_text), outline_para(decoy)]];

    split_colon_semicolon_run_in_lists(&mut pages);

    assert_eq!(pages[0].len(), 4, "lead + 2 items + the untouched trailing paragraph");
    assert_eq!(
        pages[0][3].text, decoy,
        "trailing paragraph keeps its text and reading-order position"
    );
}

#[test]
fn outline_recovery_is_page_scoped_and_uses_root_h2() {
    let mut intro = outline_para("1. Introduction");
    intro.is_list_item = true;
    intro.is_page_furniture = true;
    let mut pages = vec![vec![intro, outline_para("Methods")], vec![outline_para("Introduction")]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Introduction", 0, 1),
        PdfOutlineEntry::test_entry("Methods", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert_eq!(pages[0][0].heading_level, Some(2));
    assert_eq!(pages[0][1].heading_level, Some(3));
    assert_eq!(pages[1][0].heading_level, None);
    assert!(!pages[0][0].is_list_item);
    assert!(!pages[0][0].is_page_furniture);
}

#[test]
fn outline_recovery_without_entries_leaves_every_paragraph_unchanged() {
    let mut heading = outline_para("Introduction");
    heading.heading_level = Some(2);
    let mut pages = vec![vec![heading, outline_para("Methods")], vec![outline_para("Results")]];
    let before = format!("{pages:?}");

    recover_headings_from_outline(&mut pages, &[]);

    assert_eq!(format!("{pages:?}"), before);
}

#[test]
fn outline_recovery_calibrates_from_two_consistent_anchors() {
    let mut first = outline_para("First anchor");
    first.heading_level = Some(1);
    let mut second = outline_para("Second anchor");
    second.heading_level = Some(2);
    let mut pages = vec![vec![first, second, outline_para("Recovered")]];
    let entries = vec![
        PdfOutlineEntry::test_entry("First anchor", 0, 1),
        PdfOutlineEntry::test_entry("Second anchor", 1, 1),
        PdfOutlineEntry::test_entry("Recovered", 2, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert_eq!(pages[0][2].heading_level, Some(3));
}

#[test]
fn outline_recovery_ignores_singleton_bad_calibration_anchor() {
    let mut anchor = outline_para("Bad anchor");
    anchor.heading_level = Some(5);
    let mut pages = vec![vec![anchor, outline_para("Recovered")]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Bad anchor", 0, 1),
        PdfOutlineEntry::test_entry("Recovered", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert_eq!(pages[0][1].heading_level, Some(3));
}

/// 231425210: the continuation merge joined the bold section title `Android` with the bold
/// sub-section title stacked under it, and the joined text matched no outline entry.
#[test]
fn outline_recovery_splits_a_title_stacked_over_its_first_subsection() {
    let stacked = para(vec![
        bold_line("Android", 12.0),
        bold_line("General \u{2011} Blogs, Papers, How To\u{2019}s", 10.9),
    ]);
    let tools = para(vec![bold_line("Tools", 10.9), bold_line("Static Analysis", 10.9)]);
    let mut prose = para(vec![
        line(vec![seg("Tools", 0.0, 40.0)]),
        line(vec![seg("are listed below.", 0.0, 90.0)]),
    ]);
    prose.word_count = 4;
    let mut pages = vec![vec![stacked, tools, prose]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Android", 0, 1),
        PdfOutlineEntry::test_entry("General - Blogs, Papers, How To\u{2019}s", 1, 1),
        PdfOutlineEntry::test_entry("Tools", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    let summary: Vec<(String, Option<u8>)> = pages[0]
        .iter()
        .map(|paragraph| (paragraph_text_raw(paragraph), paragraph.heading_level))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("Android".to_string(), Some(2)),
            ("General \u{2011} Blogs, Papers, How To\u{2019}s".to_string(), Some(3)),
            ("Tools".to_string(), Some(3)),
            ("Static Analysis".to_string(), None),
            ("Tools are listed below.".to_string(), None),
        ],
        "a stacked bold title splits off at its line boundary; a prose line in the body style is not cut"
    );
}

/// medium.pdf: a two-column page welded each column into one paragraph, so the bold `Methods`
/// and the smaller sans sub-section titles under it sat inside body text, after a full stop,
/// and no outline entry matched a paragraph. A title that only repeats a word of the body,
/// or follows an unfinished sentence, stays in place.
#[test]
fn outline_recovery_splits_titles_out_of_a_welded_column() {
    let column = para(vec![
        sized_line("The outcome of treatment was related to IL28B variation.", 9.76),
        bold_line("Methods", 10.26),
        sized_line("Samples", 9.17),
        sized_line("Pre-treatment serum samples from patients who were", 9.76),
        sized_line("treated were investigated in this study as", 9.76),
        sized_line("Statistical analysis", 9.17),
        sized_line("of the cohort was planned. Each sample was", 9.76),
        sized_line("sequenced in both directions.", 9.76),
        sized_line("Statistical analysis", 9.17),
        sized_line("Statistical significance was evaluated by Fisher's exact test.", 9.76),
    ]);
    let mut pages = vec![vec![column]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Methods", 0, 1),
        PdfOutlineEntry::test_entry("Samples", 1, 1),
        PdfOutlineEntry::test_entry("Statistical analysis", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    let summary: Vec<(String, Option<u8>)> = pages[0]
        .iter()
        .map(|paragraph| (paragraph_text_raw(paragraph), paragraph.heading_level))
        .collect();
    assert_eq!(
        summary,
        vec![
            (
                "The outcome of treatment was related to IL28B variation.".to_string(),
                None
            ),
            ("Methods".to_string(), Some(2)),
            ("Samples".to_string(), Some(3)),
            (
                "Pre-treatment serum samples from patients who were treated were investigated in this study as \
Statistical analysis of the cohort was planned. Each sample was sequenced in both directions."
                    .to_string(),
                None
            ),
            ("Statistical analysis".to_string(), Some(3)),
            (
                "Statistical significance was evaluated by Fisher's exact test.".to_string(),
                None
            ),
        ]
    );
}

#[test]
fn outline_recovery_rejects_ambiguous_titles() {
    let mut pages = vec![vec![
        outline_para("Duplicate outline"),
        outline_para("Duplicate paragraph"),
        outline_para("Duplicate paragraph"),
    ]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Duplicate outline", 0, 1),
        PdfOutlineEntry::test_entry("Duplicate outline", 1, 1),
        PdfOutlineEntry::test_entry("Duplicate paragraph", 0, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert!(pages[0].iter().all(|paragraph| paragraph.heading_level.is_none()));
}

/// A page holding two consecutive sub-sections repeats their titles (`Description`,
/// `Potential Impact`). Requiring a title to be unique on its page left every such
/// repeat as plain text while its single-occurrence siblings became headings.
#[test]
fn outline_recovery_matches_titles_repeated_on_a_page_as_often_as_the_outline() {
    let mut pages = vec![vec![
        outline_heading("1. Creating a new policy version", 2),
        outline_para("Description"),
        outline_para("Potential Impact"),
        outline_heading("2. Setting the default policy version", 2),
        outline_para("Description"),
        outline_para("Potential Impact"),
    ]];
    let entries = vec![
        PdfOutlineEntry::test_entry("1. Creating a new policy version", 0, 1),
        PdfOutlineEntry::test_entry("Description", 1, 1),
        PdfOutlineEntry::test_entry("Potential Impact", 1, 1),
        PdfOutlineEntry::test_entry("2. Setting the default policy version", 0, 1),
        PdfOutlineEntry::test_entry("Description", 1, 1),
        PdfOutlineEntry::test_entry("Potential Impact", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    let levels: Vec<_> = pages[0].iter().map(|paragraph| paragraph.heading_level).collect();
    assert_eq!(
        levels,
        [Some(2), Some(3), Some(3), Some(2), Some(3), Some(3)],
        "each repeat of an outlined sub-section title must become a heading"
    );
}

#[test]
fn outline_recovery_rejects_repeated_titles_with_mismatched_counts_or_depths() {
    let mut pages = vec![vec![
        outline_para("Description"),
        outline_para("Description"),
        outline_para("Description"),
        outline_para("Overview"),
        outline_para("Overview"),
    ]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Description", 1, 1),
        PdfOutlineEntry::test_entry("Description", 1, 1),
        PdfOutlineEntry::test_entry("Overview", 0, 1),
        PdfOutlineEntry::test_entry("Overview", 1, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert!(
        pages[0].iter().all(|paragraph| paragraph.heading_level.is_none()),
        "a count mismatch leaves the pairing unknown and mixed depths leave the level unknown"
    );
}

#[test]
fn outline_recovery_rejects_semantic_non_headings() {
    let mut header = outline_para("Header");
    header.layout_class = Some(LayoutHintClass::PageHeader);
    let mut list = outline_para("List");
    list.layout_class = Some(LayoutHintClass::ListItem);
    let mut formula = outline_para("Formula");
    formula.is_formula = true;
    let mut pages = vec![vec![header, list, formula]];
    let entries = vec![
        PdfOutlineEntry::test_entry("Header", 0, 1),
        PdfOutlineEntry::test_entry("List", 0, 1),
        PdfOutlineEntry::test_entry("Formula", 0, 1),
    ];

    recover_headings_from_outline(&mut pages, &entries);

    assert!(pages[0].iter().all(|paragraph| paragraph.heading_level.is_none()));
}

#[test]
fn outline_title_normalization_handles_labels_without_aliasing_prose() {
    assert_eq!(
        normalize_outline_title("1. Introduction"),
        normalize_outline_title("Introduction")
    );
    assert_eq!(
        normalize_outline_title("IV. Results"),
        normalize_outline_title("Results")
    );
    assert_ne!(
        normalize_outline_title("A quick example"),
        normalize_outline_title("quick example")
    );
    assert_ne!(
        normalize_outline_title("2024 Report"),
        normalize_outline_title("Report")
    );
    assert_ne!(normalize_outline_title("v2 API"), normalize_outline_title("API"));
}

#[cfg(feature = "layout-detection")]
#[test]
fn empty_or_ineligible_layout_hints_use_legacy_page_processing() {
    let segments = vec![
        heuristic_segment("First paragraph.", 700.0, 220.0, false),
        heuristic_segment("Second paragraph.", 600.0, 220.0, false),
    ];
    let paragraph_gap_ys = compute_paragraph_gap_ys(&segments);
    let process = |page_hints| {
        process_single_page(
            PageInput {
                page_index: 0,
                struct_paragraphs: None,
                heuristic_segments: segments.clone(),
                page_hints,
                table_bboxes: Vec::new(),
                preserve_native_semantics: false,
                use_layout_reading_order: false,
                hint_validations: Vec::new(),
                page_width_pts: None,
                isolated_folio_frame: None,
                needs_classify: false,
                paragraph_gap_ys: paragraph_gap_ys.clone(),
                include_headers: true,
                include_footers: true,
                include_footnotes: false,
            },
            &[],
            None,
            &TextRepairWitnesses::default(),
        )
    };

    let legacy = process(None);
    let empty = process(Some(Vec::new()));
    let invalid = process(Some(vec![LayoutHint {
        class_name: crate::pdf::structure::types::LayoutHintClass::Text,
        confidence: 0.9,
        left: 0.0,
        bottom: 0.0,
        right: f32::INFINITY,
        top: 100.0,
    }]));
    let non_overlapping = process(Some(vec![LayoutHint {
        class_name: crate::pdf::structure::types::LayoutHintClass::Text,
        confidence: 0.9,
        left: 400.0,
        bottom: 0.0,
        right: 500.0,
        top: 100.0,
    }]));

    assert_eq!(format!("{empty:?}"), format!("{legacy:?}"));
    assert_eq!(format!("{invalid:?}"), format!("{legacy:?}"));
    assert_eq!(format!("{non_overlapping:?}"), format!("{legacy:?}"));
}

#[cfg(feature = "layout-detection")]
#[test]
fn page_width_reaches_layout_reading_order_graph() {
    let positioned_segment = |text: &str, x: f32, y: f32| {
        let mut segment = heuristic_segment(text, y + 10.0, 10.0, false);
        segment.x = x;
        segment.y = y;
        segment.height = 10.0;
        segment
    };
    let mut segments = vec![
        positioned_segment("bottom-left", 10.0, 205.0),
        positioned_segment("top-left", 90.0, 305.0),
        positioned_segment("top-right", 200.0, 305.0),
        positioned_segment("bottom-right", 250.0, 205.0),
    ];
    for (index, segment) in segments.iter_mut().enumerate() {
        segment.assigned_role = Some(if index % 2 == 0 { 2 } else { 3 });
    }
    let hint = |left, bottom, right, top| LayoutHint {
        class_name: crate::pdf::structure::types::LayoutHintClass::Text,
        confidence: 0.95,
        left,
        bottom,
        right,
        top,
    };
    let hints = vec![
        hint(0.0, 200.0, 120.0, 220.0),
        hint(80.0, 300.0, 160.0, 320.0),
        hint(120.0, 300.0, 240.0, 320.0),
        hint(160.0, 200.0, 280.0, 220.0),
    ];
    let process = |page_width_pts, table_bboxes, _has_emitted_table| {
        let mut pages = vec![process_single_page(
            PageInput {
                page_index: 0,
                struct_paragraphs: None,
                heuristic_segments: segments.clone(),
                page_hints: Some(hints.clone()),
                table_bboxes,
                preserve_native_semantics: true,
                use_layout_reading_order: true,
                hint_validations: Vec::new(),
                page_width_pts,
                isolated_folio_frame: None,
                needs_classify: false,
                paragraph_gap_ys: Vec::new(),
                include_headers: true,
                include_footers: true,
                include_footnotes: false,
            },
            &[],
            None,
            &TextRepairWitnesses::default(),
        )];
        reorder_pages_by_layout_region(&mut pages);
        pages[0].iter().map(paragraph_text).collect::<Vec<_>>()
    };

    assert_eq!(
        process(None, Vec::new(), false),
        ["top-left", "bottom-left", "top-right", "bottom-right"]
    );
    assert_eq!(
        process(Some(400.0), Vec::new(), false),
        ["top-left", "top-right", "bottom-left", "bottom-right"],
        "the actual page width must reach layout graph dilation"
    );
    assert_eq!(
        process(
            Some(400.0),
            vec![TableCoverage::from_rows(
                crate::types::BoundingBox {
                    x0: 0.0,
                    y0: 0.0,
                    x1: 50.0,
                    y1: 50.0,
                },
                []
            )],
            true,
        ),
        ["top-left", "top-right", "bottom-left", "bottom-right"],
        "an emitted table must not disable layout reading order for surrounding prose"
    );
}

#[cfg(feature = "layout-detection")]
#[test]
fn stacked_layout_groups_preserve_native_paragraph_assembly() {
    let segments = vec![
        heuristic_segment("One continuous", 700.0, 120.0, false),
        heuristic_segment("paragraph.", 688.0, 100.0, false),
    ];
    let hints = vec![
        LayoutHint {
            class_name: LayoutHintClass::Text,
            confidence: 0.99,
            left: 0.0,
            bottom: 685.0,
            right: 200.0,
            top: 705.0,
        },
        LayoutHint {
            class_name: LayoutHintClass::Text,
            confidence: 0.99,
            left: 0.0,
            bottom: 673.0,
            right: 200.0,
            top: 693.0,
        },
    ];
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: segments,
            page_hints: Some(hints),
            table_bboxes: Vec::new(),
            preserve_native_semantics: true,
            use_layout_reading_order: false,
            hint_validations: Vec::new(),
            page_width_pts: Some(612.0),
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "One continuous paragraph.");
}

#[cfg(feature = "layout-detection")]
#[test]
fn bboxless_emitted_table_page_preserves_native_semantics_and_layout_class() {
    let segment = heuristic_segment("Ordinary prose.", 700.0, 220.0, false);
    let paragraph_gap_ys = compute_paragraph_gap_ys(std::slice::from_ref(&segment));
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![segment],
            page_hints: Some(vec![LayoutHint {
                class_name: LayoutHintClass::Title,
                confidence: 0.99,
                left: 0.0,
                bottom: 680.0,
                right: 300.0,
                top: 720.0,
            }]),
            table_bboxes: Vec::new(),
            preserve_native_semantics: true,
            use_layout_reading_order: true,
            hint_validations: Vec::new(),
            page_width_pts: Some(612.0),
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys,
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Ordinary prose.");
    assert_eq!(output[0].heading_level, None);
    assert_eq!(output[0].layout_class, Some(LayoutHintClass::Title));
}

#[cfg(feature = "layout-detection")]
#[test]
fn emitted_table_page_annotates_caption_without_overriding_native_semantics() {
    let segment = heuristic_segment("Source: annual filing", 100.0, 220.0, false);
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![segment],
            page_hints: Some(vec![LayoutHint {
                class_name: LayoutHintClass::Caption,
                confidence: 0.99,
                left: 0.0,
                bottom: 80.0,
                right: 300.0,
                top: 120.0,
            }]),
            table_bboxes: Vec::new(),
            preserve_native_semantics: true,
            use_layout_reading_order: true,
            hint_validations: Vec::new(),
            page_width_pts: Some(612.0),
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Source: annual filing");
    assert_eq!(output[0].heading_level, None);
    assert_eq!(output[0].layout_class, Some(LayoutHintClass::Caption));
}

#[test]
fn test_heuristic_path_runs_fused_text_repairs() {
    let mut segment = heuristic_segment("Intro\u{00AD}duction, , body", 700.0, 320.0, false);
    segment.is_bold = true;

    let output = process_heuristic_segments(vec![segment]);

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Introduction, body");
    assert!(
        output[0].text.is_empty(),
        "repaired segments must remain the text source of truth"
    );
    assert_eq!(output[0].word_count, 2);

    let document = assemble_internal_document(vec![output], &[], None, &[], &Default::default());
    let element = &document.elements[0];
    assert_eq!(element.text, "Introduction, body");
    assert_eq!(element.annotations.len(), 1);
    assert_eq!(element.annotations[0].start, 0);
    assert_eq!(element.annotations[0].end as usize, element.text.len());
}

#[test]
fn test_heuristic_path_dehyphenates_wrapped_word() {
    let output = process_heuristic_segments(vec![
        heuristic_segment("Reliable soft-", 700.0, 490.0, false),
        heuristic_segment("ware handles load", 680.0, 200.0, false),
    ]);

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Reliable software handles load");
    assert_eq!(output[0].word_count, 4);
}

#[test]
fn test_heuristic_path_dehyphenates_a_word_wrapped_at_a_unicode_hyphen() {
    for hyphen in ['\u{2010}', '\u{2011}'] {
        let output = process_heuristic_segments(vec![
            heuristic_segment(&format!("Reliable soft{hyphen}"), 700.0, 490.0, false),
            heuristic_segment("ware handles load", 680.0, 200.0, false),
        ]);

        assert_eq!(output.len(), 1);
        assert_eq!(paragraph_text(&output[0]), "Reliable software handles load");
    }
}

/// The rejoin strips the trailing word by characters; counting its UTF-8 bytes instead
/// also ate the space before an accented word and welded it to its neighbour.
#[test]
fn test_heuristic_path_dehyphenates_a_non_ascii_word_without_eating_the_space_before_it() {
    let output = process_heuristic_segments(vec![
        heuristic_segment("Le petit dé-", 700.0, 490.0, false),
        heuristic_segment("jeuner est servi", 680.0, 200.0, false),
    ]);

    assert_eq!(output.len(), 1);
    assert_eq!(paragraph_text(&output[0]), "Le petit déjeuner est servi");
}

#[test]
fn test_heuristic_path_preserves_compound_and_code_hyphens() {
    let compound = process_heuristic_segments(vec![
        heuristic_segment("A cost-", 700.0, 490.0, false),
        heuristic_segment("effective design", 680.0, 200.0, false),
    ]);
    assert_eq!(paragraph_text(&compound[0]), "A cost-effective design");

    let document = assemble_internal_document(vec![compound], &[], None, &[], &Default::default());
    assert_eq!(document.elements[0].text, "A cost-effective design");

    let code = process_heuristic_segments(vec![
        heuristic_segment("let value = soft-", 700.0, 490.0, true),
        heuristic_segment("ware;", 680.0, 100.0, true),
    ]);
    assert!(code[0].is_code_block);
    assert_eq!(paragraph_text(&code[0]), "let value = soft- ware;");
}

#[test]
fn test_structure_tree_page_runs_text_repair_before_assembly() {
    let paragraphs = vec![para(vec![line(vec![seg(
        "Intro\u{00AD}duction, , body • first item • second item",
        10.0,
        320.0,
    )])])];

    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: Some(paragraphs),
            heuristic_segments: Vec::new(),
            page_hints: None,
            table_bboxes: Vec::new(),
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 3);
    assert_eq!(paragraph_text(&output[0]), "Introduction, body");
    assert!(output[1].is_list_item);
    assert_eq!(paragraph_text(&output[1]), "first item");
    assert!(output[2].is_list_item);
    assert_eq!(paragraph_text(&output[2]), "second item");
}

/// GH#3905: the split reads which glyph the source drew before text repair maps `•` to `·`.
/// Middle dots between the fields of a return-address line keep it whole; bullets in the
/// same place still open items.
#[test]
fn structure_tree_page_keeps_source_middle_dot_rows_and_splits_bullet_rows() {
    let row = "Stadt Musterstadt \u{b7} Marktplatz 1 \u{b7} 12345 Musterstadt";
    let output = process_structure_tree_page(vec![para(vec![line(vec![seg(row, 10.0, 320.0)])])]);
    assert_eq!(output.len(), 1);
    assert!(!output[0].is_list_item);
    assert_eq!(paragraph_text(&output[0]), row);

    let output = process_structure_tree_page(vec![para(vec![line(vec![seg(
        "Stadt Musterstadt \u{2022} Marktplatz 1 \u{2022} 12345 Musterstadt",
        10.0,
        320.0,
    )])])]);
    let texts: Vec<_> = output
        .iter()
        .map(|paragraph| (paragraph.is_list_item, paragraph_text(paragraph)))
        .collect();
    assert_eq!(
        texts,
        [
            (false, "Stadt Musterstadt".to_string()),
            (true, "Marktplatz 1".to_string()),
            (true, "12345 Musterstadt".to_string()),
        ]
    );
}

#[test]
fn assigned_sal_heading_survives_merge_when_layout_confirms_it() {
    let mut body = role_seg("unterminated body", 12.0, false, None);
    body.y = 688.0;
    body.baseline_y = 700.0;
    let mut annotation = role_seg("__in", 12.0, false, Some(2));
    annotation.y = 638.0;
    annotation.baseline_y = 650.0;

    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![body, annotation],
            page_hints: Some(vec![LayoutHint {
                class_name: LayoutHintClass::SectionHeader,
                confidence: 0.99,
                left: 70.0,
                bottom: 635.0,
                right: 275.0,
                top: 655.0,
            }]),
            table_bboxes: Vec::new(),
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: Vec::new(),
            #[cfg(feature = "layout-detection")]
            page_width_pts: Some(612.0),
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: Vec::new(),
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        Some(12.0),
        &TextRepairWitnesses::default(),
    );

    assert_eq!(output.len(), 2);
    assert_eq!(paragraph_text(&output[1]), "__in");
    assert_eq!(output[1].heading_level, Some(2));
    assert_eq!(output[1].layout_class, Some(LayoutHintClass::SectionHeader));
}

#[test]
fn test_case1_trailing_hyphen_full_line() {
    let mut p = para(vec![
        line(vec![full_line_seg("some soft-")]),
        line(vec![seg("ware is great", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "some software");
    assert_eq!(p.lines[1].segments[0].text, "is great");
}

/// A hyphen drawn as its own run ends the line: the stem sits in the segment before it.
#[test]
fn a_hyphen_run_after_the_word_stem_welds_the_wrapped_word() {
    let mut p = para(vec![
        line(vec![full_line_seg("insects at mea"), {
            let mut hyphen = seg("-", 480.0, 10.0);
            hyphen.baseline_y = 20.0;
            hyphen
        }]),
        line(vec![seg("sure stages were", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "insects at measure");
    assert_eq!(p.lines[0].segments.len(), 1);
    assert_eq!(p.lines[1].segments[0].text, "stages were");
}

/// A numeric stem keeps its hyphen (`5-year`), and the emptied hyphen run leaves no stray space.
#[test]
fn a_hyphen_run_after_a_number_keeps_the_compound_hyphen() {
    let mut p = hyphen_run_paragraph("a", "year plan");
    p.lines[0].segments[0].text = "over a 5".to_string();
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "over a 5-year");
    assert_eq!(p.lines[0].segments.len(), 1);
    assert_eq!(paragraph_text(&p), "over a 5-year plan");
}

/// A stem ending in a space is no word: the lone hyphen is a dash and nothing is joined.
#[test]
fn a_hyphen_run_after_a_space_is_not_welded() {
    let mut p = hyphen_run_paragraph("insects at ", "ture stages");
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "insects at ");
    assert_eq!(p.lines[0].segments[1].text, "-");
    assert_eq!(p.lines[1].segments[0].text, "ture stages");
}

/// The welded word joins its line without a trailing space where the hyphen run stood.
#[test]
fn a_welded_hyphen_run_leaves_no_double_space() {
    let mut p = hyphen_run_paragraph("insects at mea", "sure stages");
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(paragraph_text(&p), "insects at measure stages");
}

#[test]
fn test_case2_no_hyphen_full_line_no_join() {
    let mut p = para(vec![
        line(vec![full_line_seg("the soft")]),
        line(vec![seg("ware is great", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "the soft");
    assert_eq!(p.lines[1].segments[0].text, "ware is great");
}

#[test]
fn test_short_line_no_join() {
    let mut p = para(vec![
        line(vec![short_line_seg("hello")]),
        line(vec![full_line_seg("world and more")]),
    ]);
    let original_trailing = p.lines[0].segments[0].text.clone();
    let original_leading = p.lines[1].segments[0].text.clone();
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, original_trailing);
    assert_eq!(p.lines[1].segments[0].text, original_leading);
}

#[test]
fn test_code_block_not_joined() {
    let mut p = para(vec![
        line(vec![full_line_seg("some soft-")]),
        line(vec![seg("ware is code", 10.0, 200.0)]),
    ]);
    p.is_code_block = true;
    let mut paragraphs = vec![p];
    dehyphenate_paragraphs(&mut paragraphs, true, &HyphenWitnesses::default());
    assert_eq!(paragraphs[0].lines[0].segments[0].text, "some soft-");
}

#[test]
fn test_uppercase_leading_not_joined() {
    let mut p = para(vec![
        line(vec![full_line_seg("some text")]),
        line(vec![seg("Next sentence here", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "some text");
    assert_eq!(p.lines[1].segments[0].text, "Next sentence here");
}

#[test]
fn test_cjk_not_joined() {
    let mut p = para(vec![
        line(vec![full_line_seg("some \u{4E00}-")]),
        line(vec![seg("text here", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "some \u{4E00}-");
}

#[test]
fn test_real_world_software_no_join_without_hyphen() {
    let mut p = para(vec![
        line(vec![full_line_seg("advanced soft")]),
        line(vec![seg("ware development", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "advanced soft");
    assert_eq!(p.lines[1].segments[0].text, "ware development");
}

#[test]
fn test_real_world_hardware_no_join_without_hyphen() {
    let mut p = para(vec![
        line(vec![full_line_seg("modern hard")]),
        line(vec![seg("ware components", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "modern hard");
    assert_eq!(p.lines[1].segments[0].text, "ware components");
}

#[test]
fn test_leading_word_with_trailing_punctuation_no_join() {
    let mut p = para(vec![
        line(vec![full_line_seg("the soft")]),
        line(vec![seg("ware, which is great", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "the soft");
    assert_eq!(p.lines[1].segments[0].text, "ware, which is great");
}

#[test]
fn test_hyphen_only_fallback() {
    let mut trailing = seg("some soft-", 0.0, 0.0);
    trailing.baseline_y = 20.0;
    let mut p = para(vec![line(vec![trailing]), line(vec![seg("ware is great", 0.0, 0.0)])]);
    dehyphenate_line_breaks(&mut p, &HyphenWitnesses::default(), None);
    assert_eq!(p.lines[0].segments[0].text, "some software");
    assert_eq!(p.lines[1].segments[0].text, "is great");
}

#[test]
fn suspended_hyphens_on_one_baseline_are_preserved() {
    for (left, right) in [
        ("vracht-", "en verzendkosten"),
        ("In-", "en uitvoer"),
        ("onderhouds-", "en installatiewerkzaamheden"),
        ("Verkoop-", "en Leveringvoorwaarden"),
    ] {
        let mut trailing = full_line_seg(left);
        trailing.baseline_y = 100.0;
        let mut leading = seg(right, 480.0, 80.0);
        leading.baseline_y = 100.0;
        let mut paragraph = para(vec![line(vec![trailing]), line(vec![leading])]);

        dehyphenate_paragraph_lines(&mut paragraph, &HyphenWitnesses::default());

        assert_eq!(paragraph_text(&paragraph), format!("{left} {right}"));
    }
}

#[test]
fn suspended_and_wrapped_hyphens_in_one_paragraph_are_distinguished() {
    let mut suspended = full_line_seg("De bijbehorende montage-");
    suspended.baseline_y = 100.0;
    let mut wrapped = full_line_seg("en installatie-");
    wrapped.baseline_y = 100.0;
    let mut continuation = seg("handleiding wordt op aanvraag toegezonden.", 10.0, 220.0);
    continuation.baseline_y = 80.0;
    let mut paragraph = para(vec![
        line(vec![suspended]),
        line(vec![wrapped]),
        line(vec![continuation]),
    ]);

    dehyphenate_paragraph_lines(&mut paragraph, &HyphenWitnesses::default());

    assert_eq!(
        paragraph_text(&paragraph),
        "De bijbehorende montage- en installatiehandleiding wordt op aanvraag toegezonden."
    );
}

#[test]
fn dehyphenation_requires_finite_baselines_in_the_same_reading_frame() {
    let cases = [(f32::NAN, 0.0, 0.0), (20.0, 0.0, 90.0)];
    for (trailing_baseline, leading_baseline, leading_rotation) in cases {
        let mut trailing = full_line_seg("some soft-");
        trailing.baseline_y = trailing_baseline;
        let mut leading = seg("ware remains", 10.0, 100.0);
        leading.baseline_y = leading_baseline;
        leading.rotation_degrees = leading_rotation;
        let mut paragraph = para(vec![line(vec![trailing]), line(vec![leading])]);

        dehyphenate_paragraph_lines(&mut paragraph, &HyphenWitnesses::default());

        assert_eq!(paragraph_text(&paragraph), "some soft- ware remains");
    }
}

#[test]
fn test_hyphen_only_uppercase_not_joined() {
    let mut p = para(vec![
        line(vec![seg("some well-", 0.0, 0.0)]),
        line(vec![seg("Known thing", 0.0, 0.0)]),
    ]);
    dehyphenate_line_breaks(&mut p, &HyphenWitnesses::default(), None);
    assert_eq!(p.lines[0].segments[0].text, "some well-");
}

#[test]
fn wrap_classifier_welds_keeps_or_declines_by_one_policy() {
    let witnesses: HyphenWitnesses = [("price".to_string(), "determining".to_string())].into_iter().collect();
    for (left, right, expected) in [
        ("some soft-", "ware is great", WrapHyphen::Weld),
        ("mem\u{2011}", "ory", WrapHyphen::Weld),
        ("approxi\u{00ad}", "mately", WrapHyphen::Weld),
        ("a long\u{00ad}", "term plan", WrapHyphen::KeepHyphen),
        ("a price\u{00ad}", "determining step", WrapHyphen::KeepHyphen),
        ("A LONG\u{00ad}", "TERM PLAN", WrapHyphen::KeepHyphen),
        ("HISTORICAL INTER\u{00ad}", "ACTIONS WITH", WrapHyphen::NotApplicable),
        ("both pre\u{00ad}", "and post-processing", WrapHyphen::NotApplicable),
        ("COVID-", "related cases", WrapHyphen::KeepHyphen),
        ("a well-", "known result", WrapHyphen::KeepHyphen),
        ("a price-", "determining step", WrapHyphen::KeepHyphen),
        ("pre-", "and post-processing", WrapHyphen::NotApplicable),
        ("first-", "or second-order", WrapHyphen::NotApplicable),
        ("item a-", "label", WrapHyphen::KeepHyphen),
        ("a k-", "dimensional space", WrapHyphen::KeepHyphen),
        ("the 24-", "hour requirement", WrapHyphen::KeepHyphen),
        ("an (m − n)-", "dimensional sphere", WrapHyphen::KeepHyphen),
        ("HISTORICAL INTER-", "ACTIONS WITH", WrapHyphen::KeepHyphen),
        ("work on MU\u{2011}", "NIT.", WrapHyphen::KeepHyphen),
        ("BOTH PRE-", "AND POST-PROCESSING", WrapHyphen::NotApplicable),
        ("pages 12-", "14", WrapHyphen::NotApplicable),
        ("a k\u{00ad}", "th", WrapHyphen::NotApplicable),
        ("value 3\u{00ad}", "year", WrapHyphen::NotApplicable),
        ("if less than zero, enter -0-", "line 28", WrapHyphen::NotApplicable),
        ("some text--", "more words", WrapHyphen::NotApplicable),
        ("co-", "Worker", WrapHyphen::NotApplicable),
        ("some \u{4E00}\u{4E01}-", "text", WrapHyphen::NotApplicable),
        ("a pause \u{2014}", "then", WrapHyphen::NotApplicable),
    ] {
        assert_eq!(classify_wrap(left, right, &witnesses), expected, "{left:?} + {right:?}");
    }
}

#[test]
fn markdown_dehyphenation_keeps_a_suspended_hyphen_and_an_uppercase_stem_hyphen() {
    for (trailing, leading, expected) in [
        ("both pre-", "and post-processing", "both pre- and post-processing"),
        ("many COVID-", "related cases", "many COVID-related cases"),
        ("The 24-", "hour requirement", "The 24-hour requirement"),
        ("HISTORICAL INTER-", "ACTIONS WITH", "HISTORICAL INTER-ACTIONS WITH"),
    ] {
        let mut p = para(vec![
            line(vec![full_line_seg(trailing)]),
            line(vec![seg(leading, 10.0, 200.0)]),
        ]);
        dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
        assert_eq!(paragraph_text(&p), expected);
    }
}

#[test]
fn dehyphenation_leaves_a_double_hyphen_line_end_intact() {
    for has_positions in [true, false] {
        let mut paragraphs = vec![para(vec![
            line(vec![full_line_seg("some text--")]),
            line(vec![seg("more words here", 10.0, 200.0)]),
        ])];
        dehyphenate_paragraphs(&mut paragraphs, has_positions, &HyphenWitnesses::default());
        assert_eq!(paragraphs[0].lines[0].segments[0].text, "some text--");
        assert_eq!(paragraphs[0].lines[1].segments[0].text, "more words here");
    }
}

#[test]
fn dehyphenation_consumes_the_leading_word_after_leading_whitespace() {
    let mut p = para(vec![
        line(vec![full_line_seg("some soft-")]),
        line(vec![seg("  ware is great", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[0].text, "some software");
    assert_eq!(p.lines[1].segments[0].text, "is great");
}

#[test]
fn test_single_line_paragraph_skipped() {
    let mut paragraphs = vec![para(vec![line(vec![full_line_seg("single line")])])];
    dehyphenate_paragraphs(&mut paragraphs, true, &HyphenWitnesses::default());
    assert_eq!(paragraphs[0].lines[0].segments[0].text, "single line");
}

#[test]
fn test_multi_segment_line_no_join_without_hyphen() {
    let mut p = para(vec![
        line(vec![seg("first part", 10.0, 200.0), seg("soft", 220.0, 280.0)]),
        line(vec![seg("ware next words", 10.0, 200.0)]),
    ]);
    dehyphenate_paragraph_lines(&mut p, &HyphenWitnesses::default());
    assert_eq!(p.lines[0].segments[1].text, "soft");
    assert_eq!(p.lines[1].segments[0].text, "ware next words");
}

/// Regression for #1543: a hyphen appearing mid-run (not at the end of a segment's
/// text) witnesses a genuine authored compound, because a line-wrap hyphen is by
/// construction the LAST character of its segment.
///
/// Neutralisation that must break this test: stop scanning for interior hyphens (e.g.
/// only ever inspect the final character of each segment) in `collect_hyphen_witnesses`.
#[test]
fn collect_hyphen_witnesses_finds_a_mid_run_compound() {
    let pages = vec![vec![seg("the price-determining factors apply", 0.0, 0.0)]];

    let witnesses = collect_hyphen_witnesses(&pages);

    assert!(
        witnesses.contains(&("price".to_string(), "determining".to_string())),
        "a mid-run hyphen must witness its own compound: got {witnesses:?}"
    );
}

/// A producer that writes every hyphen as U+2010/U+2011 witnesses its compounds with
/// those characters; an ASCII-only scan would let a wrapped `cross‑` / `account` weld.
#[test]
fn collect_hyphen_witnesses_finds_a_unicode_hyphen_compound() {
    let pages = vec![vec![seg(
        "allow cross\u{2011}account and long\u{2010}lived roles",
        0.0,
        0.0,
    )]];

    let witnesses = collect_hyphen_witnesses(&pages);

    assert!(witnesses.contains(&("cross".to_string(), "account".to_string())));
    assert!(witnesses.contains(&("long".to_string(), "lived".to_string())));
}

/// The load-bearing negative for #1543: a hyphen at the END of a segment's text is,
/// by construction, a line-wrap candidate rather than evidence of an authored
/// compound. If this hyphen were witnessed, the collector would preserve every
/// trailing hyphen it exists to judge, defeating the whole mechanism.
///
/// Neutralisation that must break this test: delete the end-of-run guard (the
/// `1..characters.len() - 1` range excluding the last index) in
/// `collect_hyphen_witnesses`.
#[test]
fn collect_hyphen_witnesses_ignores_a_hyphen_at_the_end_of_a_run() {
    let pages = vec![vec![seg("are based on the price-", 0.0, 0.0)]];

    let witnesses = collect_hyphen_witnesses(&pages);

    assert!(
        witnesses.is_empty(),
        "a trailing hyphen must never become a witness: got {witnesses:?}"
    );
}

/// A pair witnessed only by the document's own mid-line usage -- absent from the
/// static `PRESERVED_LEXICAL_COMPOUNDS` list -- must still license preservation.
///
/// Neutralisation that must break this test: make `should_preserve_lexical_hyphen`
/// ignore its `hyphen_witnesses` argument and consult only the static list.
#[test]
fn should_preserve_lexical_hyphen_true_for_a_witnessed_pair_not_in_the_static_list() {
    let mut witnesses = HyphenWitnesses::default();
    witnesses.insert(("price".to_string(), "determining".to_string()));

    assert!(should_preserve_lexical_hyphen("price", "determining", &witnesses));
}

#[test]
fn run_in_list_split_keeps_inline_formatting_and_item_boxes() {
    let lines = [
        ("The board is authorised to exclude subscription rights:", false, 700.0),
        ("to exclude fractional amounts from the rights;", true, 680.0),
        ("where new shares are issued against cash.", false, 660.0),
    ];
    let mut source = para(
        lines
            .iter()
            .map(|&(text, is_bold, y)| {
                let mut segment = seg(text, 50.0, 300.0);
                segment.y = y;
                segment.baseline_y = y;
                segment.height = 10.0;
                segment.is_bold = is_bold;
                line(vec![segment])
            })
            .collect(),
    );
    source.block_bbox = Some((50.0, 660.0, 350.0, 710.0));
    let mut pages = vec![vec![source]];

    split_colon_semicolon_run_in_lists(&mut pages);

    assert_eq!(pages[0].len(), 3);
    assert_eq!(
        pages[0]
            .iter()
            .map(|fragment| fragment
                .lines
                .iter()
                .flat_map(|line| &line.segments)
                .map(|s| s.text.as_str())
                .collect())
            .collect::<Vec<Vec<&str>>>(),
        lines.map(|(text, ..)| vec![text])
    );
    assert!(pages[0].iter().all(|fragment| fragment.text.is_empty()));
    assert!(pages[0][1].lines[0].segments[0].is_bold);
    assert_eq!(pages[0][1].block_bbox, Some((50.0, 680.0, 350.0, 690.0)));
    assert_eq!(pages[0][2].block_bbox, Some((50.0, 660.0, 350.0, 670.0)));
}

#[test]
fn run_in_list_split_keeps_the_recorded_text_when_the_segments_differ_from_it() {
    let mut segment = seg("The board is authorised to exclude subscription rights:", 50.0, 300.0);
    segment.is_bold = true;
    let tail = seg(
        "to exclude frac- tions from the rights; where shares are issued for cash.",
        50.0,
        300.0,
    );
    let mut source = para(vec![line(vec![segment]), line(vec![tail])]);
    source.text = "The board is authorised to exclude subscription rights: to exclude fractions from the \
                   rights; where shares are issued for cash."
        .to_string();
    source.block_bbox = Some((50.0, 660.0, 350.0, 710.0));
    let mut pages = vec![vec![source]];

    split_colon_semicolon_run_in_lists(&mut pages);

    assert_eq!(
        pages[0]
            .iter()
            .map(|fragment| fragment.text.as_str())
            .collect::<Vec<_>>(),
        [
            "The board is authorised to exclude subscription rights:",
            "to exclude fractions from the rights;",
            "where shares are issued for cash."
        ]
    );
    assert!(pages[0].iter().all(|fragment| fragment.lines.is_empty()));
    assert!(
        pages[0]
            .iter()
            .all(|fragment| fragment.block_bbox == Some((50.0, 660.0, 350.0, 710.0)))
    );
}

/// The page prints the values twice inside the table's box and the cells hold them once, so the
/// paragraph is a row the table missed, not a copy of what it holds.
#[test]
fn table_dominant_cleanup_keeps_a_copy_the_cells_do_not_hold() {
    let text = "2,350 3.75";
    let mut paragraph = outline_para(text);
    paragraph.block_bbox = Some((10.0, 350.0, 490.0, 390.0));
    let mut table = table_with_body_rows(TABLE_DOMINANT_MIN_BODY_ROWS, "4,012 17.50");
    table.cells[1][0] = text.to_string();
    let coverage = [table_coverage(&table).expect("a table with a box")];
    let mut tables_only = vec![vec![paragraph.clone()]];
    let once = words_printed_in_tables(&[column_seg(text, 72.0, 60.0, 360.0)], &coverage);
    suppress_table_dominant_paragraph_spill(&mut tables_only, std::slice::from_ref(&table), &[once]);
    assert!(tables_only[0].is_empty(), "a copy of the cells is spill");

    let mut pages = vec![vec![paragraph]];
    let twice = words_printed_in_tables(&[360.0, 380.0].map(|y| column_seg(text, 72.0, 60.0, y)), &coverage);
    suppress_table_dominant_paragraph_spill(&mut pages, &[table], &[twice]);
    assert_eq!(pages[0].len(), 1);
    assert_eq!(paragraph_text_raw(&pages[0][0]), text);
}
