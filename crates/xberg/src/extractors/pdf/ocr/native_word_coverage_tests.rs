use super::*;
use crate::types::internal::ElementKind;

#[test]
fn native_word_placement_uses_the_selected_read_frame_and_preserves_legacy_plugins() {
    let pdf = PdfDocument::from_bytes(ink_ownership::page_bytes("", "", &[])).unwrap();
    let mut typed = ExtractedDocument::default();
    typed
        .metadata
        .additional
        .insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), serde_json::json!(1224.0));
    typed.metadata.additional.insert(
        OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
        serde_json::json!(1584.0),
    );
    typed.ocr_read_receipt = Some(crate::ocr_receipt::OcrReadReceipt {
        processed_size: Some((612, 792)),
        ..Default::default()
    });
    assert_eq!(
        ReadPlacement::of(&pdf, 0, &typed).map(|place| place.raster),
        Some((612, 792))
    );

    let mut invalid_typed = typed.clone();
    invalid_typed.ocr_read_receipt.as_mut().unwrap().processed_size = Some((0, 792));
    assert!(ReadPlacement::of(&pdf, 0, &invalid_typed).is_none());
    invalid_typed.ocr_read_receipt.as_mut().unwrap().processed_size = None;
    assert!(ReadPlacement::of(&pdf, 0, &invalid_typed).is_none());

    let mut legacy = ExtractedDocument::default();
    legacy
        .metadata
        .additional
        .insert(OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(), serde_json::json!(612.0));
    legacy
        .metadata
        .additional
        .insert(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(), serde_json::json!(792.0));
    assert_eq!(
        ReadPlacement::of(&pdf, 0, &legacy).map(|place| place.raster),
        Some((612, 792))
    );
}

#[test]
fn should_ignore_only_known_hocr_run_bookkeeping_in_a_plain_page() {
    let mut doc = super::super::document::flat_ocr_page_document("real source words");
    doc.metadata
        .additional
        .insert("source_format".into(), serde_json::json!("hocr"));
    doc.metadata
        .additional
        .insert("table_count".into(), serde_json::json!(0));
    assert!(has_only_certified_tesseract_text(&doc));
    assert!(!super::super::document::ocr_page_has_only_plain_payload(&doc));

    let mut unknown = doc.clone();
    unknown
        .metadata
        .additional
        .insert("unknown".into(), serde_json::json!(0));
    assert!(!has_only_certified_tesseract_text(&unknown));

    let mut invalid = doc.clone();
    invalid
        .metadata
        .additional
        .insert("table_count".into(), serde_json::json!(1));
    assert!(!has_only_certified_tesseract_text(&invalid));

    doc.elements[0].kind = ElementKind::Heading { level: 1 };
    assert!(!has_only_certified_tesseract_text(&doc));
}

#[test]
fn should_accept_the_count_of_words_tesseract_placed_in_non_text_blocks_as_run_bookkeeping() {
    let mut doc = super::super::document::flat_ocr_page_document("real source words");
    doc.metadata
        .additional
        .insert("non_text_block_word_count".into(), serde_json::json!(2));
    assert!(has_only_certified_tesseract_text(&doc));

    doc.metadata
        .additional
        .insert("non_text_block_word_count".into(), serde_json::json!("two"));
    assert!(!has_only_certified_tesseract_text(&doc));
}

mod hanging_underscore {
    use super::*;
    use xberg_native_pdf::layout::TextLine;

    fn rect(x: f32, y: f32, width: f32, height: f32) -> Rect {
        Rect { x, y, width, height }
    }

    fn line_at(x: f32, y: f32, width: f32) -> TextLine {
        let bbox = rect(x, y, width, 9.0);
        TextLine {
            words: Vec::new(),
            bbox,
            text: "_mm_mask_i64scatter_pd".into(),
        }
    }

    fn read(text: &str, left: f32, top: f32, right: f32, bottom: f32) -> Vec<(String, LineBox)> {
        vec![(
            text.to_owned(),
            LineBox {
                left,
                top,
                right,
                bottom,
            },
        )]
    }

    #[test]
    fn should_place_an_underscore_that_hangs_just_below_its_line_on_that_line() {
        let lines = [line_at(45.0, 138.0, 400.0)];
        let placed = read_on_native_lines(&read("_", 276.5, 136.8, 280.3, 137.8), &lines).expect("placed");
        assert!(
            placed[0].1,
            "a hanging underscore must show glyph ink, as a read over a native word does"
        );
    }

    #[test]
    fn should_not_place_other_words_that_miss_every_line() {
        let lines = [line_at(45.0, 138.0, 400.0)];
        assert!(read_on_native_lines(&read("x", 276.5, 136.8, 280.3, 137.8), &lines).is_none());
        assert!(read_on_native_lines(&read("-", 276.5, 136.8, 280.3, 137.8), &lines).is_none());
    }

    #[test]
    fn should_not_place_an_underscore_far_from_a_line_or_beside_it() {
        let lines = [line_at(45.0, 138.0, 400.0)];
        assert!(read_on_native_lines(&read("_", 276.5, 128.0, 280.3, 129.0), &lines).is_none());
        assert!(read_on_native_lines(&read("_", 476.5, 136.8, 480.3, 137.8), &lines).is_none());
    }
}

#[test]
fn should_compare_a_table_read_to_its_words_without_the_table_markup() {
    let content = "| Value | Type |\n| --- | --- |\n| 00H | General |";
    let words = ["Value", "Type", "00H", "General", "|", "|"];
    assert!(content_holds_exactly_the_read_words(content, words.iter().copied()));
    assert!(!content_holds_exactly_the_read_words(
        content,
        ["Value", "Type", "00H"].iter().copied()
    ));
    assert!(!content_holds_exactly_the_read_words(
        content,
        ["Value", "Type", "00H", "Special"].iter().copied()
    ));
    assert!(
        !content_holds_exactly_the_read_words(
            "Value Type 00H General",
            ["General", "00H", "Type", "Value"].iter().copied()
        ),
        "a page without table markup keeps the exact word order"
    );
}

#[test]
fn should_undo_the_pipe_escape_of_a_table_cell_when_comparing_a_read() {
    let content = "| Name | Value |\n| --- | --- |\n| \\|A32_X2APIC_PPR | 0 |";
    let words = ["Name", "Value", "|A32_X2APIC_PPR", "0"];
    assert!(content_holds_exactly_the_read_words(content, words.iter().copied()));
    assert!(
        !content_holds_exactly_the_read_words(content, ["Name", "Value", "A32_X2APIC_PPR", "0"].iter().copied()),
        "the leading bar is part of the read word"
    );
}

#[test]
fn should_reject_a_table_read_whose_words_differ_from_the_iterator_words() {
    let content = "| Value | Type |\n| --- | --- |";
    assert!(content_holds_exactly_the_read_words(
        content,
        ["Value", "Type"].iter().copied()
    ));
    assert!(!content_holds_exactly_the_read_words(
        content,
        ["Value", "Kind"].iter().copied()
    ));
}

#[test]
fn should_certify_a_page_of_text_and_tables_only_when_it_holds_exactly_the_read_words() {
    let read = "| Value | Type |\n| --- | --- |\n| 00H | General |";
    let mut doc = super::super::document::flat_ocr_page_document("Table 3-12 Encoding");
    let index = doc.push_table(crate::types::Table {
        cells: vec![
            vec!["Value".into(), "Type".into()],
            vec!["00H".into(), "General".into()],
        ],
        page_number: 1,
        ..Default::default()
    });
    doc.elements.push(crate::types::internal::InternalElement::text(
        ElementKind::Table { table_index: index },
        "",
        0,
    ));
    let page_read = format!("Table 3-12 Encoding {read}");
    assert!(only_segments_certified_tesseract_text_and_tables(&doc, &page_read));
    assert!(
        !only_segments_certified_tesseract_text_and_tables(&doc, &format!("{page_read} Extra")),
        "a read word the structure lacks is content the native page would drop"
    );
    assert!(!only_segments_certified_tesseract_text(&doc, &page_read));

    let mut extra_cell = doc.clone();
    extra_cell.tables[0].cells[1].push("Extra".into());
    assert!(
        !only_segments_certified_tesseract_text_and_tables(&extra_cell, &page_read),
        "a cell word the certified markdown lacks would be emitted uncertified"
    );

    let mut with_image = doc.clone();
    with_image.images.push(Default::default());
    assert!(!only_segments_certified_tesseract_text_and_tables(
        &with_image,
        &page_read
    ));
}

mod glued_cells {
    use super::*;

    const HEIGHT: f32 = 10.0;

    fn at(left: f32, right: f32) -> LineBox {
        LineBox {
            left,
            top: 0.0,
            right,
            bottom: HEIGHT,
        }
    }

    fn glues(native: LineBox, read: &[(&str, LineBox)]) -> bool {
        glues_token("abcd", native, read)
    }

    fn glues_token(token: &str, native: LineBox, read: &[(&str, LineBox)]) -> bool {
        let read: Vec<(String, LineBox)> = read.iter().map(|(text, place)| ((*text).to_owned(), *place)).collect();
        native_word_glues_separate_cells(&[(token.to_owned(), native)], &read)
    }

    #[test]
    fn should_not_veto_a_gap_just_below_the_box_height() {
        assert!(!glues(
            at(0.0, 100.0),
            &[("ab", at(0.0, 40.0)), ("cd", at(49.9, 100.0))]
        ));
    }

    #[test]
    fn should_veto_a_gap_just_above_the_box_height() {
        assert!(glues(at(0.0, 100.0), &[("ab", at(0.0, 40.0)), ("cd", at(50.1, 100.0))]));
    }

    #[test]
    fn should_not_veto_a_split_inside_a_word() {
        assert!(!glues(
            at(0.0, 100.0),
            &[("ab", at(0.0, 48.0)), ("cd", at(51.0, 100.0))]
        ));
    }

    #[test]
    fn should_not_veto_a_gap_that_punctuation_fills() {
        let dots = ("....", at(30.0, 70.0));
        assert!(!glues(
            at(0.0, 100.0),
            &[("ab", at(0.0, 30.0)), dots, ("cd", at(70.0, 100.0))]
        ));
        assert!(glues(at(0.0, 100.0), &[("ab", at(0.0, 30.0)), ("cd", at(70.0, 100.0))]));
    }

    #[test]
    fn should_still_veto_a_gap_with_a_table_rule_read_in_it() {
        let rule = ("|", at(47.0, 48.0));
        assert!(glues(
            at(0.0, 100.0),
            &[("ab", at(0.0, 40.0)), rule, ("cd", at(55.0, 100.0))]
        ));
    }

    #[test]
    fn should_still_veto_a_gap_with_a_lone_dot_read_in_it() {
        let dot = (".", at(47.0, 48.0));
        assert!(glues(
            at(0.0, 100.0),
            &[("ab", at(0.0, 40.0)), dot, ("cd", at(55.0, 100.0))]
        ));
    }

    #[test]
    fn should_close_a_gap_with_a_leader_run_of_dots_or_an_ellipsis() {
        for leader in ["...", "......", "\u{2026}", "_____", "-----"] {
            assert!(
                !glues(
                    at(0.0, 100.0),
                    &[("ab", at(0.0, 40.0)), (leader, at(42.0, 53.0)), ("cd", at(55.0, 100.0))]
                ),
                "{leader}"
            );
        }
    }

    #[test]
    fn should_not_veto_a_label_joined_to_its_value_by_a_leader_the_read_dropped() {
        let read = [("Introduction", at(0.0, 60.0)), ("12", at(90.0, 100.0))];
        assert!(!glues_token("Introduction.........12", at(0.0, 100.0), &read));
        assert!(!glues_token("Introduction\u{2026}12", at(0.0, 100.0), &read));
        assert!(glues_token("Introduction12", at(0.0, 100.0), &read));
    }

    #[test]
    fn should_veto_a_wide_gap_elsewhere_in_a_token_that_holds_a_leader_run() {
        let read = [("ab", at(0.0, 20.0)), ("cd", at(60.0, 80.0)), ("ef", at(120.0, 140.0))];
        assert!(glues_token("ab___cdef", at(0.0, 140.0), &read));
    }

    #[test]
    fn should_not_veto_the_gap_at_the_run_of_a_token_that_holds_one() {
        let at_run_only = [("ab", at(0.0, 20.0)), ("cdef", at(60.0, 100.0))];
        assert!(!glues_token("ab___cdef", at(0.0, 100.0), &at_run_only));
        let pmc = [("PMC0", at(0.0, 20.0)), ("PMC1", at(80.0, 100.0))];
        assert!(!glues_token("PMC0___PMC1", at(0.0, 100.0), &pmc));
    }

    fn split_read<'a>(first: &'a str, second: &'a str) -> [(&'a str, LineBox); 2] {
        [(first, at(0.0, 20.0)), (second, at(80.0, 100.0))]
    }

    #[test]
    fn should_count_only_letters_and_digits_before_a_run() {
        for (token, first, second) in [
            ("a.b...cd", "ab", "cd"),
            ("(ab)...cd", "ab", "cd"),
            ("a-b---c", "ab", "c"),
            ("a_b___c", "ab", "c"),
        ] {
            assert!(
                !glues_token(token, at(0.0, 100.0), &split_read(first, second)),
                "{token}"
            );
        }
        assert!(glues_token("a.b...cd", at(0.0, 100.0), &split_read("a", "bcd")));
        assert!(glues_token("(ab)...cd", at(0.0, 100.0), &split_read("abc", "d")));
    }

    #[test]
    fn should_place_a_run_at_the_start_or_end_of_a_token_outside_every_gap() {
        assert!(glues_token("...abc", at(0.0, 100.0), &split_read("a", "bc")));
        assert!(glues_token("abc...", at(0.0, 100.0), &split_read("ab", "c")));
    }

    #[test]
    fn should_exempt_the_gap_at_each_of_two_runs_in_one_token() {
        let read = [("ab", at(0.0, 20.0)), ("cd", at(60.0, 80.0)), ("ef", at(120.0, 140.0))];
        assert!(!glues_token("ab___cd___ef", at(0.0, 140.0), &read));
        let off = [("abc", at(0.0, 30.0)), ("d", at(70.0, 80.0)), ("ef", at(120.0, 140.0))];
        assert!(glues_token("ab___cd___ef", at(0.0, 140.0), &off));
    }

    #[test]
    fn should_treat_mixed_leader_characters_as_one_run() {
        assert!(!glues_token("a.._b", at(0.0, 100.0), &split_read("a", "b")));
        assert!(glues_token("a.._bc", at(0.0, 100.0), &split_read("ab", "c")));
    }

    #[test]
    fn should_count_a_letter_that_lowercases_to_two_characters_once() {
        let read = [("\u{130}", at(0.0, 20.0)), ("x", at(80.0, 100.0))];
        assert!(!glues_token("\u{130}___x", at(0.0, 100.0), &read));
    }

    #[test]
    fn should_keep_the_ocr_read_when_a_miscounted_letter_precedes_a_dropped_leader() {
        let read = [("Itern", at(0.0, 50.0)), ("5", at(90.0, 100.0))];
        assert!(glues_token("Item...5", at(0.0, 100.0), &read));
        let exact = [("Item", at(0.0, 40.0)), ("5", at(90.0, 100.0))];
        assert!(!glues_token("Item...5", at(0.0, 100.0), &exact));
    }

    #[test]
    fn should_let_a_read_leader_box_overlap_a_neighbour_by_a_tenth_of_the_line_height() {
        let leader = |left: f32, right: f32| [("ab", at(0.0, 40.0)), ("...", at(left, right)), ("cd", at(55.0, 100.0))];
        assert!(!glues(at(0.0, 100.0), &leader(39.0, 56.0)));
        assert!(glues(at(0.0, 100.0), &leader(38.0, 53.0)));
        assert!(glues(at(0.0, 100.0), &leader(41.0, 57.0)));
    }

    #[test]
    fn should_not_close_a_gap_with_a_lone_two_dot_leader() {
        let read = [
            ("ab", at(0.0, 40.0)),
            ("\u{2025}", at(42.0, 53.0)),
            ("cd", at(55.0, 100.0)),
        ];
        assert!(glues(at(0.0, 100.0), &read));
    }

    #[test]
    fn should_not_let_a_read_leader_that_starts_before_the_previous_word_ends_close_a_gap() {
        let read = [
            ("ab", at(0.0, 40.0)),
            ("_____", at(0.0, 100.0)),
            ("cd", at(60.0, 100.0)),
        ];
        assert!(glues(at(0.0, 100.0), &read));
    }

    #[test]
    fn should_not_let_a_read_leader_that_starts_inside_the_previous_word_close_a_gap() {
        let read = [
            ("ab", at(0.0, 40.0)),
            ("-----", at(30.0, 55.0)),
            ("cd", at(60.0, 100.0)),
        ];
        assert!(glues(at(0.0, 100.0), &read));
    }

    /// A leader that starts after the previous word passes the left-edge check, so only the
    /// position clause judges it: past the next word's left edge by more than the slack it is a
    /// rule drawn through the word and the gap still vetoes, within the slack it closes the gap.
    #[test]
    fn should_measure_a_read_leader_that_starts_after_the_previous_word_by_how_far_past_the_next_word_it_ends() {
        let leader = |right: f32| {
            [
                ("ab", at(0.0, 40.0)),
                (".....", at(41.0, right)),
                ("cd", at(60.0, 100.0)),
            ]
        };
        assert!(glues(at(0.0, 100.0), &leader(61.5)));
        assert!(!glues(at(0.0, 100.0), &leader(61.0)));
        assert!(!glues(at(0.0, 100.0), &leader(60.5)));
    }

    /// The head accepts a short leader read fully inside a wide gap: it closes the gap.
    #[test]
    fn should_close_a_wide_gap_with_a_short_leader_read_inside_it() {
        assert!(!glues(
            at(0.0, 100.0),
            &[("ab", at(0.0, 40.0)), ("...", at(48.0, 51.0)), ("cd", at(60.0, 100.0))]
        ));
    }

    #[test]
    fn should_treat_a_run_of_three_leader_characters_as_the_smallest_leader() {
        let read = [("a", at(0.0, 20.0)), ("b", at(80.0, 100.0))];
        assert!(glues_token("a..b", at(0.0, 100.0), &read));
        assert!(glues_token("a--b", at(0.0, 100.0), &read));
        assert!(!glues_token("a...b", at(0.0, 100.0), &read));
        let gap = [("a", at(0.0, 20.0)), ("..", at(30.0, 60.0)), ("b", at(80.0, 100.0))];
        assert!(glues_token("ab", at(0.0, 100.0), &gap));
    }

    #[test]
    fn should_veto_a_single_underscore_token_over_three_read_boxes() {
        let read = [
            ("Thread1", at(0.0, 50.0)),
            ("Ovf", at(90.0, 120.0)),
            ("PMC1", at(160.0, 200.0)),
        ];
        assert!(glues_token("Thread1Ovf_PMC1", at(0.0, 200.0), &read));
    }

    #[test]
    fn should_not_veto_a_tight_pipe_read_between_two_words() {
        let read = [("a", at(0.0, 10.0)), ("|", at(11.0, 12.0)), ("b", at(13.0, 23.0))];
        assert!(!glues_token("a|b", at(0.0, 23.0), &read));
    }

    #[test]
    fn should_accept_the_midline_ellipsis_and_the_two_dot_leader() {
        let read = [("Item", at(0.0, 40.0)), ("5", at(90.0, 100.0))];
        assert!(!glues_token("Item\u{22EF}5", at(0.0, 100.0), &read));
        assert!(!glues_token("Item\u{2025}\u{2025}5", at(0.0, 100.0), &read));
        let gap = [
            ("Item", at(0.0, 40.0)),
            ("\u{22EF}", at(50.0, 80.0)),
            ("5", at(90.0, 100.0)),
        ];
        assert!(!glues_token("Item5", at(0.0, 100.0), &gap));
    }

    #[test]
    fn should_measure_a_gap_from_the_furthest_edge_of_the_words_before_it() {
        let read = [("wide", at(0.0, 100.0)), ("x", at(10.0, 20.0)), ("y", at(105.0, 115.0))];
        assert!(!glues(at(0.0, 130.0), &read));
        let far = [("wide", at(0.0, 100.0)), ("x", at(10.0, 20.0)), ("y", at(115.0, 125.0))];
        assert!(glues(at(0.0, 130.0), &far));
    }

    #[test]
    fn should_not_veto_a_box_without_height() {
        let flat = LineBox {
            top: 5.0,
            bottom: 5.0,
            ..at(0.0, 100.0)
        };
        assert!(!glues(flat, &[("ab", at(0.0, 30.0)), ("cd", at(70.0, 100.0))]));
    }

    #[test]
    fn should_keep_the_prior_outcome_for_a_word_set_sideways() {
        let tall = LineBox {
            left: 0.0,
            top: 0.0,
            right: HEIGHT,
            bottom: 100.0,
        };
        let part = |top: f32, bottom: f32| LineBox {
            left: 0.0,
            top,
            right: HEIGHT,
            bottom,
        };
        assert!(!glues(tall, &[("ab", part(0.0, 30.0)), ("cd", part(70.0, 100.0))]));
    }
}

mod ink_ownership {
    use super::*;
    use crate::types::Metadata;

    const PAGE: (f32, f32) = (612.0, 792.0);
    const SCALE: f32 = 2.0;
    pub(super) const WORKING_BYTES: usize = 64 << 20;
    const PROSE: [&str; 6] = [
        "The committee met on Tuesday to review the plans for the library.",
        "Members asked about the schedule, budget, and planned parking.",
        "The architect said work would start after the winter season ends.",
        "A vote is planned for the next regular meeting of the council.",
        "Residents may send written comments before the end of the month.",
        "The treasurer reported that the reserve fund remained steady this year.",
    ];

    #[test]
    fn covered_layer_proof_distinguishes_yellow_text_from_a_later_cover() {
        let yellow = pdf_between("1 1 0 rg", "");
        let covered = pdf_between("1 1 0 rg", "1 g 0 0 612 792 re f");
        let body = Rect::new(0.0, 0.0, 612.0, 792.0);
        for (page, expected) in [(yellow, false), (covered, true)] {
            assert_eq!(native_page_layer_covered(&page, 0, WORKING_BYTES, &|| false), expected);
            assert_eq!(
                native_regions_covered(&page, 0, WORKING_BYTES, &|| false, &[body]),
                [expected]
            );
        }
    }

    #[test]
    fn covered_layer_proof_keeps_achromatic_evidence_under_tight_budget() {
        // The second 144-dpi render fits beside retained gray samples, but not beside the
        // full RGBA raster and separate mask required for chromatic ink.
        const TIGHT_BYTES: usize = 26 << 20;
        let body = Rect::new(0.0, 0.0, 612.0, 792.0);
        let render_mask = |page: &PdfDocument, budget| {
            xberg_native_pdf::rendering::render_covered_layer_text_ink_mask(
                page,
                0,
                INK_PROOF_DPI,
                budget,
                MIN_VISIBLE_CONTRAST,
                || false,
            )
        };
        let yellow = pdf_between("1 1 0 rg", "");
        assert!(matches!(
            render_mask(&yellow, TIGHT_BYTES),
            Err(xberg_native_pdf::Error::InvalidOperation(message))
                if message.contains("exceeds security_limits.max_content_size")
        ));

        for (paint, visible) in [("0 g", pdf_between("0 g", "")), ("1 1 0 rg", yellow)] {
            // The final raster determines whether the compact path applies, regardless of paint.
            let visible_mask = render_mask(&visible, WORKING_BYTES)
                .expect("visible ink must fit with room for both renders")
                .expect("uninterrupted render");
            assert!(visible_mask.changed.contains(&1), "{paint}");
            drop(visible_mask);
            assert!(!native_page_layer_covered(&visible, 0, WORKING_BYTES, &|| false));
            assert_eq!(
                native_regions_covered(&visible, 0, WORKING_BYTES, &|| false, &[body]),
                [false]
            );

            let covered = pdf_between(paint, "1 g 0 0 612 792 re f");
            let covered_mask = render_mask(&covered, TIGHT_BYTES)
                .expect("the achromatic covered page must fit")
                .expect("uninterrupted render");
            assert!(!covered_mask.changed.contains(&1), "{paint}");
            drop(covered_mask);
            assert!(
                native_page_layer_covered(&covered, 0, TIGHT_BYTES, &|| false),
                "{paint}"
            );
            assert_eq!(
                native_regions_covered(&covered, 0, TIGHT_BYTES, &|| false, &[body]),
                [true],
                "{paint}"
            );
        }
    }

    #[test]
    fn margin_rows_distinguish_faint_text_from_a_gray_cover() {
        let faint = pdf_between("0.9 g", "");
        let (rows, kept_white) =
            native_margin_row_visibility(&faint, 0, WORKING_BYTES, false, &|| false).expect("faint rows");
        assert!(!kept_white);
        assert!(rows.iter().any(|(text, visible)| text == "mov eax, ebx" && *visible));

        let covered = pdf_with("0.5 g 60 670 200 45 re f");
        let (rows, kept_white) =
            native_margin_row_visibility(&covered, 0, WORKING_BYTES, false, &|| false).expect("covered rows");
        assert!(!kept_white);
        assert!(rows.iter().any(|(text, visible)| text == "mov eax, ebx" && !*visible));
        assert!(rows.iter().any(|(text, visible)| text == PROSE[0] && *visible));
    }
    const LAYER: &str = concat!(
        "mov eax, ebx\n",
        "call puts\n",
        "The committee met on Tuesday to review the plans for the library.\n",
        "Members asked about the schedule, budget, and planned parking.\n",
        "The architect said work would start after the winter season ends.\n",
        "A vote is planned for the next regular meeting of the council.\n",
        "Residents may send written comments before the end of the month.\n",
        "The treasurer reported that the reserve fund remained steady this year.",
    );

    fn pdf_with(extra_content: &str) -> PdfDocument {
        pdf_between("", extra_content)
    }

    fn pdf_between(under_text: &str, over_text: &str) -> PdfDocument {
        pdf_with_lost_glyphs(under_text, over_text, &[])
    }

    /// A page whose text also holds one glyph without a Unicode value at each of `lost`.
    fn pdf_with_lost_glyphs(under_text: &str, over_text: &str, lost: &[(i32, i32, i32)]) -> PdfDocument {
        PdfDocument::from_bytes(page_bytes(under_text, over_text, lost)).unwrap()
    }

    pub(super) fn page_bytes(under_text: &str, over_text: &str, lost: &[(i32, i32, i32)]) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};

        let prose: String = PROSE
            .iter()
            .enumerate()
            .map(|(at, line)| format!("BT /F1 12 Tf 72 {} Td ({line}) Tj ET\n", 640 - 20 * at))
            .collect();
        let lost: String = lost
            .iter()
            .map(|(x, y, size)| format!("BT /F2 {size} Tf {x} {y} Td <0044> Tj ET\n"))
            .collect();
        let content = format!(
            "{under_text}\nBT /F1 12 Tf 72 700 Td (mov eax, ebx) Tj ET\n\
             BT /F1 12 Tf 72 680 Td (call puts) Tj ET\n{prose}\n{lost}{over_text}"
        );
        let mut document = Document::with_version("1.5");
        let pages_id = document.new_object_id();
        let font_id = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Courier",
        });
        let cmap = b"begincmap /CMapName /Probe def /CMapType 2 def \
            1 begincodespacerange <0000> <FFFF> endcodespacerange \
            5 beginbfchar <0041> <0041> <0044> <0000> <0063> <0063> <0061> <0061> <0066> <0066> endbfchar endcmap";
        let unicode_id = document.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
        let program = include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../xberg-native-pdf/tests/fixtures/fonts/DejaVuSansMono.ttf"
        ));
        let program_id = document.add_object(Stream::new(
            dictionary! { "Length1" => program.len() as i64 },
            program.to_vec(),
        ));
        let descriptor_id = document.add_object(dictionary! {
            "Type" => "FontDescriptor", "FontName" => "ABCDEF+Probe", "Flags" => 4,
            "FontFile2" => program_id,
            "FontBBox" => vec![0.into(), (-200).into(), 1000.into(), 800.into()],
            "ItalicAngle" => 0, "Ascent" => 800, "Descent" => -200, "CapHeight" => 700, "StemV" => 80,
        });
        let descendant_id = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "CIDFontType2", "BaseFont" => "ABCDEF+Probe",
            "CIDSystemInfo" => dictionary! {"Registry" => Object::string_literal("Adobe"),
                "Ordering" => Object::string_literal("Identity"), "Supplement" => 0},
            "FontDescriptor" => descriptor_id, "DW" => 600, "CIDToGIDMap" => "Identity",
        });
        let lost_font_id = document.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type0", "BaseFont" => "ABCDEF+Probe",
            "Encoding" => "Identity-H", "DescendantFonts" => vec![descendant_id.into()],
            "ToUnicode" => unicode_id,
        });
        let content_id = document.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page_id = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "Contents" => content_id,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font_id, "F2" => lost_font_id } },
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
        });
        document.objects.insert(
            pages_id,
            Object::Dictionary(dictionary! {
                "Type" => "Pages", "Kids" => vec![page_id.into()], "Count" => 1,
            }),
        );
        let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
        document.trailer.set("Root", catalog_id);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        bytes
    }

    fn iterator_word(text: &str, placed: Rect) -> OcrElement {
        let raster_height = PAGE.1 * SCALE;
        OcrElement {
            text: text.to_owned(),
            level: OcrElementLevel::Word,
            geometry: OcrBoundingGeometry::Rectangle {
                left: (placed.x * SCALE) as u32,
                top: (raster_height - (placed.y + placed.height) * SCALE) as u32,
                width: (placed.width * SCALE) as u32,
                height: (placed.height * SCALE) as u32,
            },
            backend_metadata: [("backend".to_owned(), serde_json::json!("tesseract-iterator"))].into(),
            ..Default::default()
        }
    }

    fn read_of(words: Vec<OcrElement>) -> ExtractedDocument {
        let mut metadata = Metadata::default();
        metadata.additional.insert(
            OCR_PROCESSED_IMAGE_WIDTH_METADATA_KEY.into(),
            serde_json::json!((PAGE.0 * SCALE) as u32),
        );
        metadata.additional.insert(
            OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY.into(),
            serde_json::json!((PAGE.1 * SCALE) as u32),
        );
        ExtractedDocument {
            content: words
                .iter()
                .map(|word| word.text.as_str())
                .collect::<Vec<_>>()
                .join(" "),
            ocr_elements: words,
            metadata,
            ..Default::default()
        }
    }

    fn ink_owned(pdf: &PdfDocument, layer: &str, read: &ExtractedDocument) -> bool {
        native_text_paints_all_read_ink(
            pdf,
            0,
            layer,
            read,
            InkProofLimits {
                thresholds: &OcrQualityThresholds::default(),
                max_working_bytes: WORKING_BYTES,
                cancelled: &|| false,
            },
        )
    }

    pub(super) fn native_word_boxes(pdf: &PdfDocument) -> Vec<(String, Rect)> {
        pdf.extract_text_lines(0)
            .unwrap()
            .iter()
            .flat_map(|line| line.words.iter().map(|word| (word.text.clone(), word.bbox)))
            .collect()
    }

    fn owns(pdf: &PdfDocument, read_texts: Option<&[&str]>) -> bool {
        let boxes = native_word_boxes(pdf);
        assert_eq!(boxes.len(), LAYER.split_whitespace().count(), "{boxes:?}");
        let words = boxes
            .iter()
            .enumerate()
            .map(|(at, (text, placed))| {
                iterator_word(
                    read_texts
                        .and_then(|texts| texts.get(at).copied())
                        .unwrap_or(text.as_str()),
                    *placed,
                )
            })
            .collect();
        ink_owned(pdf, LAYER, &read_of(words))
    }

    #[test]
    fn should_own_a_read_whose_words_differ_from_the_native_words_it_sits_on() {
        let pdf = pdf_with("");
        assert!(owns(&pdf, None));
        assert!(owns(&pdf, Some(&["rnov", "eax.", "ebx", "ca11", "puts"])));
    }

    /// A render of the proof that needs more work than the page may use proves nothing.
    #[test]
    fn should_not_own_a_read_when_the_page_has_too_little_work_left() {
        use crate::pdf::native::added_page_work::testing::document_within;
        let bytes = page_bytes("", "", &[]);
        let (pdf, used) = document_within(&bytes, u64::MAX);
        assert!(owns(&pdf, None));
        assert!(used() > 0, "the proof draws the page");
        assert!(owns(&document_within(&bytes, used()).0, None));
        assert!(!owns(&document_within(&bytes, used() - 1).0, None));
    }

    /// The read of `pdf` with its widest native word read as two words at its two ends, `apart`
    /// or touching in the middle of the word.
    fn read_splitting_widest_word(pdf: &PdfDocument, apart: bool) -> ExtractedDocument {
        let boxes = native_word_boxes(pdf);
        let widest = (0..boxes.len())
            .max_by(|a, b| boxes[*a].1.width.total_cmp(&boxes[*b].1.width))
            .unwrap();
        let words = boxes
            .iter()
            .enumerate()
            .flat_map(|(at, (text, placed))| {
                if at != widest {
                    return vec![iterator_word(text, *placed)];
                }
                let piece = if apart { placed.width * 0.2 } else { placed.width / 2.0 };
                let (head, tail) = text.split_at(text.len() / 2);
                vec![
                    iterator_word(
                        head,
                        Rect {
                            width: piece,
                            ..*placed
                        },
                    ),
                    iterator_word(
                        tail,
                        Rect {
                            x: placed.x + placed.width - piece,
                            width: piece,
                            ..*placed
                        },
                    ),
                ]
            })
            .collect();
        read_of(words)
    }

    #[test]
    fn should_not_own_a_native_word_that_glues_read_words_a_cell_apart() {
        let pdf = pdf_with("");
        assert!(!ink_owned(&pdf, LAYER, &read_splitting_widest_word(&pdf, true)));
    }

    #[test]
    fn should_own_a_native_word_whose_read_words_touch() {
        let pdf = pdf_with("");
        assert!(ink_owned(&pdf, LAYER, &read_splitting_widest_word(&pdf, false)));
    }

    #[test]
    fn should_not_own_a_word_over_a_fill_that_ends_inside_it() {
        let pdf = pdf_between("0.6 g 72 696 10 14 re f 0 g", "");
        assert!(!owns(&pdf, None));
    }

    #[test]
    fn should_own_text_on_a_flat_shaded_background() {
        let pdf = pdf_between("0.6 g 60 670 200 45 re f 0 g", "");
        assert!(owns(&pdf, None));
    }

    #[test]
    fn should_not_own_a_word_painted_over_by_an_opaque_rectangle() {
        let pdf = pdf_with("1 g 72 696 43 14 re f");
        assert!(!owns(&pdf, None));
    }

    #[test]
    fn should_not_own_a_word_struck_by_a_vector_stroke() {
        let pdf = pdf_with("0 G 1 w 70 702 m 130 702 l S");
        assert!(!owns(&pdf, None));
    }

    #[test]
    fn should_not_own_a_stroked_box_outside_every_native_line() {
        let pdf = pdf_with("0 G 1 w 150 676 m 190 676 l 190 690 l 150 690 l h S");
        let mut boxes = native_word_boxes(&pdf);
        let outlined = Rect {
            x: 150.0,
            y: 676.0,
            width: 40.0,
            height: 14.0,
        };
        boxes.push(("outlined".into(), outlined));
        let words = boxes
            .iter()
            .map(|(text, placed)| iterator_word(text, *placed))
            .collect();
        assert!(!ink_owned(
            &pdf,
            "mov eax, ebx
call puts",
            &read_of(words)
        ));
    }

    #[test]
    fn should_own_a_read_word_on_blank_paper_inside_a_native_line() {
        let pdf = pdf_with("");
        let boxes = native_word_boxes(&pdf);
        let (first, second) = (boxes[0].1, boxes[1].1);
        let gap = Rect {
            x: first.x + first.width + 1.0,
            y: first.y,
            width: second.x - first.x - first.width - 2.0,
            height: first.height,
        };
        assert!(gap.width > 1.0, "{first:?} {second:?}");
        let mut words: Vec<_> = boxes
            .iter()
            .map(|(text, placed)| iterator_word(text, *placed))
            .collect();
        words.push(iterator_word("ghost", gap));
        assert!(ink_owned(&pdf, LAYER, &read_of(words)));
    }

    #[test]
    fn should_not_own_a_read_when_no_word_shows_glyph_ink() {
        let pdf = pdf_with("");
        let boxes = native_word_boxes(&pdf);
        let first = boxes[0].1;
        let blank = Rect {
            x: first.x,
            y: first.y + 3.0 * first.height,
            width: first.width,
            height: first.height,
        };
        assert!(!ink_owned(
            &pdf,
            "mov eax, ebx",
            &read_of(vec![iterator_word("mov", blank)])
        ));
    }

    #[test]
    fn should_not_own_a_word_box_shifted_mostly_off_its_line() {
        let pdf = pdf_with("");
        let mut boxes = native_word_boxes(&pdf);
        let last = boxes.len() - 1;
        boxes[last].1.y -= 0.6 * boxes[last].1.height;
        let words = boxes
            .iter()
            .map(|(text, placed)| iterator_word(text, *placed))
            .collect();
        assert!(!ink_owned(&pdf, LAYER, &read_of(words)));
    }

    #[test]
    fn should_not_own_a_page_whose_native_text_has_a_single_undecodable_character() {
        let pdf = pdf_with("");
        let words = native_word_boxes(&pdf)
            .iter()
            .map(|(text, placed)| iterator_word(text, *placed))
            .collect();
        assert!(!ink_owned(
            &pdf,
            &LAYER.replace("budget", "bud\u{E000}et"),
            &read_of(words)
        ));
    }

    fn read_matching_ink(pdf: &PdfDocument) -> ExtractedDocument {
        let words = native_word_boxes(pdf)
            .iter()
            .map(|(text, placed)| iterator_word(text, *placed))
            .collect();
        read_of(words)
    }

    /// `layer` with each word for which `wrong(index)` holds replaced by one the page never shows.
    fn layer_with_words_wrong(wrong: impl Fn(usize) -> bool) -> String {
        LAYER
            .split(' ')
            .enumerate()
            .map(|(at, word)| if wrong(at) { "zzzz" } else { word })
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// A read of `pdf` whose first `misread` words with letters or digits are words the page never shows.
    fn read_misreading(pdf: &PdfDocument, misread: usize) -> (ExtractedDocument, usize) {
        let mut left = misread;
        let mut solid = 0;
        let words = native_word_boxes(pdf)
            .iter()
            .map(|(text, placed)| {
                if text.chars().any(char::is_alphanumeric) {
                    solid += 1;
                    if left > 0 {
                        left -= 1;
                        return iterator_word("zzzz", *placed);
                    }
                }
                iterator_word(text, *placed)
            })
            .collect();
        (read_of(words), solid)
    }

    #[test]
    fn should_own_a_read_that_misreads_up_to_the_agreement_floor() {
        let pdf = pdf_with("");
        let (_, solid) = read_misreading(&pdf, 0);
        let allowed = ((1.0 - MIN_NATIVE_READ_AGREEMENT) * solid as f64).floor() as usize;
        assert!(allowed > 0, "{solid} words leave room for a misread");
        assert!(ink_owned(&pdf, LAYER, &read_misreading(&pdf, allowed).0));
    }

    #[test]
    fn should_not_own_a_read_that_misreads_past_the_agreement_floor() {
        let pdf = pdf_with("");
        let (_, solid) = read_misreading(&pdf, 0);
        let allowed = ((1.0 - MIN_NATIVE_READ_AGREEMENT) * solid as f64).floor() as usize;
        assert!(!ink_owned(&pdf, LAYER, &read_misreading(&pdf, allowed + 1).0));
    }

    #[test]
    fn should_not_own_a_read_that_contradicts_a_third_of_the_native_words() {
        let pdf = pdf_with("");
        let (_, solid) = read_misreading(&pdf, 0);
        assert!(!ink_owned(&pdf, LAYER, &read_misreading(&pdf, solid / 3).0));
    }

    #[test]
    fn should_not_own_a_page_whose_native_word_lies_under_a_fill_the_read_omits() {
        let pdf = pdf_with("1 g 72 696 43 14 re f");
        let covered = |placed: &Rect| placed.x + placed.width <= 72.0 + 43.0;
        let words: Vec<_> = native_word_boxes(&pdf)
            .iter()
            .filter(|(_, placed)| !covered(placed))
            .map(|(text, placed)| iterator_word(text, *placed))
            .collect();
        assert!(words.len() < native_word_boxes(&pdf).len(), "a native word is covered");
        assert!(!ink_owned(&pdf, LAYER, &read_of(words)));
    }

    #[test]
    fn should_not_prefer_a_native_layer_the_read_does_not_confirm() {
        let pdf = pdf_with("");
        let read = read_matching_ink(&pdf);
        assert!(!ink_owned(&pdf, &layer_with_words_wrong(|_| true), &read));
    }

    const LOST_AT: [(i32, i32, i32); 4] = [(300, 740, 12), (300, 720, 12), (300, 700, 12), (300, 680, 12)];

    /// The layer and a read of `pdf` with the text `read_as(index)` over each lost glyph, if any.
    fn lost_glyph_page_over(
        lost: &[(i32, i32, i32)],
        over_text: &str,
        read_as: impl Fn(usize) -> Option<&'static str>,
    ) -> (PdfDocument, String, ExtractedDocument) {
        let pdf = pdf_with_lost_glyphs("", over_text, lost);
        let mut words = Vec::new();
        let mut seen = 0;
        for (text, placed) in native_word_boxes(&pdf) {
            if text.contains('\u{FFFD}') {
                let at = lost
                    .iter()
                    .position(|(x, y, size)| {
                        placed.x >= *x as f32 - 1.0
                            && placed.x <= (*x + *size) as f32
                            && placed.y >= *y as f32 - *size as f32
                            && placed.y <= (*y + *size) as f32
                    })
                    .expect("a lost glyph of the page");
                if let Some(read) = read_as(at) {
                    words.push(iterator_word(read, placed));
                }
                seen += 1;
            } else {
                words.push(iterator_word(&text, placed));
            }
        }
        assert_eq!(seen, lost.len());
        let layer = format!("{LAYER}{}", "\n\u{FFFD}".repeat(lost.len()));
        (pdf, layer, read_of(words))
    }

    fn lost_glyph_page_where(
        lost: &[(i32, i32, i32)],
        read_if: impl Fn(usize) -> bool,
    ) -> (PdfDocument, String, ExtractedDocument) {
        lost_glyph_page_over(lost, "", |at| read_if(at).then_some("O"))
    }

    fn lost_glyph_page(lost: &[(i32, i32, i32)], read_at: &[usize]) -> (PdfDocument, String, ExtractedDocument) {
        lost_glyph_page_where(lost, |at| read_at.contains(&at))
    }

    #[test]
    fn should_keep_native_text_whose_lost_glyphs_the_read_does_not_see() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT, &[]);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_keep_native_text_when_the_read_sees_few_of_its_lost_glyphs() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT, &[0]);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_take_the_read_when_it_sees_half_of_the_lost_glyphs() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT, &[0, 2]);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_take_the_read_when_it_sees_most_of_the_lost_glyphs() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT, &[0, 1, 3]);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_keep_native_text_when_the_read_sees_one_of_three_lost_glyphs() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT[..3], &[1]);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_take_the_read_when_it_sees_two_of_three_lost_glyphs() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT[..3], &[0, 2]);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_keep_native_text_when_a_kind_of_one_glyph_is_read_among_many_unread() {
        let lost = [LOST_AT[0], LOST_AT[1], LOST_AT[2], LOST_AT[3], (420, 740, 18)];
        let (pdf, layer, read) = lost_glyph_page_where(&lost, |at| at == 4);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_take_the_read_when_it_recovers_most_lost_glyphs_across_two_kinds() {
        let lost = [(420, 740, 18), LOST_AT[0], LOST_AT[1], LOST_AT[2]];
        let (pdf, layer, read) = lost_glyph_page_where(&lost, |at| at != 0);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    /// A recovered heading of twelve glyphs beside twenty unread symbols of another size.
    fn heading_beside_symbols() -> Vec<(i32, i32, i32)> {
        let heading = (0..12).map(|at| (590, 780 - 24 * at, 18));
        let symbols = (0..20).map(|at| (40, 760 - 30 * at, 12));
        heading.chain(symbols).collect()
    }

    #[test]
    fn should_take_the_read_that_recovers_a_heading_beside_many_unread_symbols() {
        let lost = heading_beside_symbols();
        let (pdf, layer, read) = lost_glyph_page_where(&lost, |at| at < 12);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_keep_native_text_when_only_the_symbols_beside_a_heading_are_unread_and_the_heading_is_too() {
        let lost = heading_beside_symbols();
        let (pdf, layer, read) = lost_glyph_page_where(&lost, |_| false);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_not_count_a_stray_mark_over_a_lost_glyph_as_a_read() {
        let (pdf, layer, read) = lost_glyph_page_over(&LOST_AT, "", |at| (at < 3).then_some("|"));
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_count_a_letter_over_a_lost_glyph_as_a_read() {
        let (pdf, layer, read) = lost_glyph_page_over(&LOST_AT, "", |at| (at < 2).then_some("l"));
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_keep_native_text_whose_two_lost_glyphs_are_unread() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT[..2], &[]);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_not_own_a_page_whose_lost_glyph_lies_under_a_fill() {
        let lost = [LOST_AT[0], LOST_AT[1]];
        let (pdf, layer, read) = lost_glyph_page_over(&lost, "1 g 296 738 16 14 re f", |_| None);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_not_own_a_faint_mark_between_native_words_that_the_read_sees() {
        let pdf = pdf_with("");
        let boxes = native_word_boxes(&pdf);
        let (first, second) = (boxes[0].1, boxes[1].1);
        let gap = Rect {
            x: first.x + first.width + 1.0,
            y: first.y,
            width: second.x - first.x - first.width - 2.0,
            height: first.height,
        };
        let faint = format!("0.84 g {} {} {} {} re f 0 g", gap.x, gap.y, gap.width / 2.0, gap.height);
        let pdf = pdf_with(&faint);
        let mut words: Vec<_> = native_word_boxes(&pdf)
            .iter()
            .map(|(text, placed)| iterator_word(text, *placed))
            .collect();
        words.push(iterator_word("ghost", gap));
        assert!(!ink_owned(&pdf, LAYER, &read_of(words)));
    }

    #[test]
    fn should_take_the_read_that_recovers_heading_glyphs_whose_sizes_differ_beside_unread_symbols() {
        let heading = (0..6).map(|at| (590, 780 - 24 * at, 18 + at));
        let symbols = (0..3).map(|at| (40, 760 - 30 * at, 12));
        let lost: Vec<_> = heading.chain(symbols).collect();
        let (pdf, layer, read) = lost_glyph_page_where(&lost, |at| at < 6);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_keep_native_text_when_only_a_few_fragmented_glyphs_are_read_among_unread_ones() {
        let heading = (0..6).map(|at| (590, 780 - 24 * at, 18 + at));
        let symbols = (0..3).map(|at| (40, 760 - 30 * at, 12));
        let lost: Vec<_> = heading.chain(symbols).collect();
        let (pdf, layer, read) = lost_glyph_page_where(&lost, |at| at == 0);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_take_the_read_over_a_word_that_holds_a_lost_glyph_even_when_the_read_drops_it() {
        let pdf = pdf_with_lost_glyphs("", "BT /F2 12 Tf 300 500 Td <0063006100660044> Tj ET", &[]);
        let boxes = native_word_boxes(&pdf);
        assert!(boxes.iter().any(|(text, _)| text == "caf\u{FFFD}"), "{boxes:?}");
        let words = boxes
            .iter()
            .map(|(text, placed)| iterator_word(if text.contains('\u{FFFD}') { "caf" } else { text }, *placed))
            .collect();
        let layer = format!("{LAYER}\ncaf\u{FFFD}");
        assert!(!ink_owned(&pdf, &layer, &read_of(words)));
    }

    fn solid_words_of_prose_page() -> usize {
        native_word_boxes(&pdf_with(""))
            .iter()
            .filter(|(text, _)| text.chars().any(char::is_alphanumeric))
            .count()
    }

    fn margin_grid(count: usize) -> Vec<(i32, i32, i32)> {
        (0..count)
            .map(|at| (10 + 15 * (at / 40) as i32, 780 - 16 * (at % 40) as i32, 12))
            .collect()
    }

    #[test]
    fn should_keep_native_text_with_as_many_lost_glyphs_as_words() {
        let (pdf, layer, read) = lost_glyph_page(&margin_grid(solid_words_of_prose_page()), &[]);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_take_the_read_when_lost_glyphs_outnumber_the_native_words() {
        let (pdf, layer, read) = lost_glyph_page(&margin_grid(solid_words_of_prose_page() + 1), &[]);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_take_the_read_that_sees_the_only_lost_glyph() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT[..1], &[0]);
        assert!(!ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_keep_native_text_whose_only_lost_glyph_is_unread() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT[..1], &[]);
        assert!(ink_owned(&pdf, &layer, &read));
    }

    #[test]
    fn should_not_own_a_layer_with_a_lost_glyph_that_no_native_word_holds() {
        let (pdf, layer, read) = lost_glyph_page(&LOST_AT, &[]);
        assert!(!ink_owned(&pdf, &format!("{layer}\n\u{FFFD}"), &read));
    }

    #[test]
    fn should_not_render_when_cancelled() {
        let pdf = pdf_with("");
        let words = native_word_boxes(&pdf)
            .iter()
            .map(|(text, placed)| iterator_word(text, *placed))
            .collect();
        assert!(!native_text_paints_all_read_ink(
            &pdf,
            0,
            LAYER,
            &read_of(words),
            InkProofLimits {
                thresholds: &OcrQualityThresholds::default(),
                max_working_bytes: WORKING_BYTES,
                cancelled: &|| true,
            },
        ));
    }

    /// The read of every native word of `pdf` at its own box, with `text` naming each word's text.
    fn read_at_native_boxes(pdf: &PdfDocument, text: impl Fn(usize, &str) -> String) -> ExtractedDocument {
        let words = native_word_boxes(pdf)
            .iter()
            .enumerate()
            .map(|(at, (native, placed))| iterator_word(&text(at, native), *placed))
            .collect();
        read_of(words)
    }

    fn placed(pdf: &PdfDocument, read: &ExtractedDocument) -> std::collections::HashSet<String> {
        read_words_at_native_place(pdf, 0, read)
    }

    #[test]
    fn should_place_read_words_only_where_a_native_word_with_the_same_letters_lies() {
        let pdf = pdf_with("");
        let words = native_word_boxes(&pdf);
        let at = |word: &str| words.iter().position(|(text, _)| text == word).unwrap();
        let (committee, tuesday, budget) = (at("committee"), at("Tuesday"), at("budget,"));
        let read = read_at_native_boxes(&pdf, |index, native| match index {
            _ if index == committee => "Tuesday".to_owned(),
            _ if index == tuesday => "Wednesday".to_owned(),
            _ if index == budget => "BUDGET".to_owned(),
            _ => native.to_owned(),
        });
        let placed = placed(&pdf, &read);
        assert!(placed.contains("library"), "{placed:?}");
        assert!(placed.contains("eax"), "{placed:?}");
        assert!(
            placed.contains("budget"),
            "case and punctuation are ignored: {placed:?}"
        );
        assert!(!placed.contains("tuesday"), "read at another word's place: {placed:?}");
        assert!(!placed.contains("committee"), "read as another word: {placed:?}");
        assert!(!placed.contains("wednesday"), "no native word spells it: {placed:?}");
    }

    #[test]
    fn a_box_with_multiple_words_does_not_prove_whole_word_placement() {
        let here = native_box(Rect::new(10.0, 20.0, 30.0, 40.0));
        let elsewhere = native_box(Rect::new(100.0, 20.0, 120.0, 40.0));
        let native = [("budgetdesign", here), ("budget-design", here), ("budget", elsewhere)];
        let read = [("budget-design", here), ("BUDGET!", elsewhere)];
        assert_eq!(placed_word_keys(native, read, 1), ["budget".to_owned()].into());
    }

    #[test]
    fn repeated_words_cannot_exceed_the_comparison_budget_or_leave_partial_proof() {
        let here = native_box(Rect::new(10.0, 20.0, 30.0, 40.0));
        let elsewhere = native_box(Rect::new(100.0, 20.0, 120.0, 40.0));
        let native = [("verified", here), ("repeat", here), ("repeat", here)];
        let read = [("verified", here), ("repeat", elsewhere)];
        assert_eq!(placed_word_keys(native, read, 3), ["verified".to_owned()].into());
        assert!(placed_word_keys(native, read, 2).is_empty());
    }

    #[test]
    fn should_place_no_word_of_a_read_without_word_elements() {
        let pdf = pdf_with("");
        let mut read = read_at_native_boxes(&pdf, |_, native| native.to_owned());
        assert!(placed(&pdf, &read).contains("committee"));
        read.ocr_elements = Vec::new();
        assert!(placed(&pdf, &read).is_empty());
        read.ocr_elements = Vec::new();
        assert!(placed(&pdf, &read).is_empty());
    }

    #[test]
    fn should_place_no_word_of_a_read_whose_words_are_not_iterator_words() {
        let pdf = pdf_with("");
        let mut read = read_at_native_boxes(&pdf, |_, native| native.to_owned());
        for word in &mut read.ocr_elements {
            word.backend_metadata.clear();
        }
        assert!(placed(&pdf, &read).is_empty());
    }

    #[test]
    fn should_place_no_word_of_a_read_without_a_raster_size() {
        let pdf = pdf_with("");
        let mut read = read_at_native_boxes(&pdf, |_, native| native.to_owned());
        read.metadata.additional.remove(OCR_PROCESSED_IMAGE_HEIGHT_METADATA_KEY);
        assert!(placed(&pdf, &read).is_empty());
    }

    #[test]
    fn should_place_no_word_on_a_rotated_page() {
        let upright = pdf_with("");
        let read = read_at_native_boxes(&upright, |_, native| native.to_owned());
        assert!(placed(&upright, &read).contains("committee"));
        let mut document = lopdf::Document::load_mem(&page_bytes("", "", &[])).unwrap();
        let page_id = *document.get_pages().values().next().unwrap();
        document
            .get_object_mut(page_id)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Rotate", 90_i64);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        let rotated = PdfDocument::from_bytes(bytes).unwrap();
        assert!(!native_word_boxes(&rotated).is_empty());
        assert!(placed(&rotated, &read).is_empty());
    }
}

/// A framed row of the text layer above the prose: asterisk runs around one word, in the plain font.
const FRAME: &str = "BT /F1 12 Tf 72 740 Td (***** Header *****) Tj ET";
/// The key of the read row of [`redrawn_rows::the_committee`].
const KEY: &str = "aeris the committee";

/// The clauses that decide which letters of a read word the layer holds, on boxes alone.
mod layer_reading_clauses {
    use super::*;

    fn at(left: f32, right: f32) -> LineBox {
        LineBox {
            left,
            right,
            top: 100.0,
            bottom: 110.0,
        }
    }

    fn layer(words: &[(&str, f32, f32)]) -> Vec<(String, LineBox)> {
        words
            .iter()
            .map(|&(text, left, right)| (text.to_owned(), at(left, right)))
            .collect()
    }

    #[test]
    fn a_read_word_spelled_by_the_layer_words_under_it_reads_them() {
        let words = layer(&[("of", 0.0, 10.0), ("a", 14.0, 20.0)]);
        assert_eq!(
            layer_reading("ofa", &at(0.0, 20.0), &words),
            Some(LayerReading::Spelled)
        );
        assert_eq!(
            layer_reading("OF-A", &at(0.0, 20.0), &words),
            Some(LayerReading::Spelled)
        );
    }

    #[test]
    fn a_read_word_with_letters_where_the_layer_drew_marks_reads_on_marks() {
        let words = layer(&[("*****", 0.0, 30.0), ("Header", 34.0, 70.0)]);
        assert_eq!(
            layer_reading("AERIS", &at(0.0, 30.0), &words),
            Some(LayerReading::OnMarks)
        );
        assert_eq!(
            layer_reading("AERISHeader", &at(0.0, 70.0), &words),
            Some(LayerReading::OnMarks)
        );
        assert_eq!(
            layer_reading("*****", &at(0.0, 30.0), &words),
            Some(LayerReading::Spelled),
            "marks read as marks"
        );
    }

    /// The layer words are taken left to right, whatever order the layer gives them in.
    #[test]
    fn a_read_word_reads_the_layer_words_left_to_right() {
        let words = layer(&[("header", 34.0, 70.0), ("Running", 0.0, 30.0)]);
        assert_eq!(
            layer_reading("Runningheader", &at(0.0, 70.0), &words),
            Some(LayerReading::Spelled)
        );
        assert_eq!(layer_reading("headerRunning", &at(0.0, 70.0), &words), None);
    }

    /// Letters the layer words do not hold are words the layer lacks, unless a layer word of marks stands there.
    #[test]
    fn a_read_word_with_letters_the_layer_words_lack_reads_nothing_of_the_layer() {
        let words = layer(&[("2025", 0.0, 30.0)]);
        assert_eq!(layer_reading("aaaaaa2025", &at(0.0, 30.0), &words), None);
        let words = layer(&[("7.", 0.0, 10.0)]);
        assert_eq!(
            layer_reading("7Confidential", &at(0.0, 10.0), &words),
            None,
            "a stop is in a word"
        );
    }

    /// The runs between the marks stand in the read in order, the first at its start and the last at its end.
    #[test]
    fn a_read_word_holds_every_layer_word_around_the_marks_in_order() {
        let words = layer(&[
            ("**", 0.0, 10.0),
            ("Part", 12.0, 30.0),
            ("**", 32.0, 40.0),
            ("One", 42.0, 60.0),
            ("**", 62.0, 70.0),
        ]);
        let over = at(0.0, 70.0);
        assert_eq!(
            layer_reading("xxPartyyOnezz", &over, &words),
            Some(LayerReading::OnMarks)
        );
        assert_eq!(layer_reading("xxOneyyPartzz", &over, &words), None, "out of order");
        assert_eq!(
            layer_reading("xxPartyyzz", &over, &words),
            None,
            "a layer word is missing"
        );
        let words = layer(&[("Part", 0.0, 20.0), ("**", 22.0, 30.0), ("One", 32.0, 50.0)]);
        let over = at(0.0, 50.0);
        assert_eq!(layer_reading("PartxxOne", &over, &words), Some(LayerReading::OnMarks));
        assert_eq!(
            layer_reading("aPartxxOne", &over, &words),
            None,
            "a letter before the first word"
        );
        assert_eq!(
            layer_reading("PartxxOnes", &over, &words),
            None,
            "a letter after the last word"
        );
    }

    /// Glyphs mapped to spaces give no layer word: a read word over them owns none and reads nothing of the
    /// layer, though a layer word of spaces would be marks alone.
    #[test]
    fn a_read_word_over_glyphs_the_layer_maps_to_spaces_reads_nothing_of_the_layer() {
        let words = layer(&[("Page", 0.0, 20.0), ("            ", 30.0, 90.0)]);
        assert_eq!(layer_reading("Confidential", &at(30.0, 90.0), &words), None);
        assert_eq!(layer_reading("Confidential", &at(30.0, 90.0), &[]), None);
    }

    /// A layer word with a character that stands for no letter cannot be what the read saw.
    #[test]
    fn a_read_word_over_a_layer_word_it_cannot_spell_reads_nothing_of_the_layer() {
        for unspelled in ["\u{E000}\u{E001}", "\u{F0000}", "\u{10FFFD}", "\u{FFFD}", "\u{7}\u{7}"] {
            let words = layer(&[(unspelled, 0.0, 30.0)]);
            assert_eq!(layer_reading("draft", &at(0.0, 30.0), &words), None, "{unspelled:?}");
        }
        let words = layer(&[("*\u{E000}*", 0.0, 30.0)]);
        assert_eq!(
            layer_reading("AIA", &at(0.0, 30.0), &words),
            None,
            "one such character is enough"
        );
    }
}

mod redrawn_rows {
    use super::ink_ownership::{WORKING_BYTES, native_word_boxes, page_bytes};
    use super::*;
    use crate::types::internal::OcrWordBox;

    /// A word of an hOCR line at `placed`, as fractions of the 612 by 792 page with the top edge at zero.
    fn word_at(text: &str, placed: Rect) -> OcrWordBox {
        OcrWordBox {
            text: text.into(),
            bounds: [
                placed.x / 612.0,
                1.0 - (placed.y + placed.height) / 792.0,
                (placed.x + placed.width) / 612.0,
                1.0 - placed.y / 792.0,
            ],
        }
    }

    fn box_of(pdf: &PdfDocument, word: &str) -> Rect {
        native_word_boxes(pdf)
            .into_iter()
            .find(|(text, _)| text == word)
            .map(|(_, placed)| placed)
            .expect("the page draws the word")
    }

    fn redrawn(pdf: &PdfDocument, lines: &[Vec<OcrWordBox>]) -> ahash::AHashSet<String> {
        redrawn_row_keys(pdf, 0, lines, WORKING_BYTES, &|| false)
    }

    /// A read row that takes the first asterisk run of the frame for letters, then reads two prose words.
    fn the_committee(pdf: &PdfDocument) -> Vec<OcrWordBox> {
        vec![
            word_at("AERIS", box_of(pdf, "*****")),
            word_at("The", box_of(pdf, "The")),
            word_at("committee", box_of(pdf, "committee")),
        ]
    }

    #[test]
    fn a_line_read_on_the_glyphs_of_the_layer_over_blank_paper_is_redrawn() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        assert_eq!(redrawn(&pdf, &[the_committee(&pdf)]), [KEY.to_owned()].into());
    }

    /// Pen ink too faint for the contrast of a visible word still varies the ground under the word: the line
    /// that reads it is no redrawn row, though `word_ink` takes the word as drawn by the layer alone.
    #[test]
    fn a_line_over_faint_pen_ink_is_not_redrawn() {
        let upright = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let committee = box_of(&upright, "committee");
        let mark = format!(
            "q 0.9 g {} {} {} {} re f Q",
            committee.x + committee.width / 4.0,
            committee.y + committee.height / 4.0,
            committee.width / 2.0,
            committee.height / 2.0
        );
        let pdf = PdfDocument::from_bytes(page_bytes(&mark, FRAME, &[])).unwrap();
        let media = upright_media_box(&pdf, 0).unwrap();
        let rasters =
            xberg_native_pdf::rendering::render_text_ink_rasters(&pdf, 0, INK_PROOF_DPI, WORKING_BYTES, || false)
                .unwrap()
                .unwrap();
        let placed = LineBox {
            left: committee.x,
            right: committee.x + committee.width,
            top: committee.y,
            bottom: committee.y + committee.height,
        };
        let scale = INK_PROOF_DPI as f32 / 72.0;
        assert_eq!(
            word_ink(&rasters, &placed, media, scale),
            Some(true),
            "the control: the mark is below the contrast of a visible word"
        );
        assert!(redrawn(&pdf, &[the_committee(&pdf)]).is_empty());
    }

    /// Grain of a scan under the native word leaves no flat ground, so the line is no redrawn row and the
    /// page keeps both rows. The grain is a checkerboard of one-point squares a few grey levels off white.
    #[test]
    fn a_line_over_scan_grain_is_not_redrawn() {
        let upright = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let committee = box_of(&upright, "committee");
        let mut grain = String::from("q 0.98 g");
        for column in 0..committee.width.ceil() as u32 {
            for row in 0..committee.height.ceil() as u32 {
                if (column + row) % 2 == 0 {
                    grain.push_str(&format!(
                        " {} {} 1 1 re",
                        committee.x + column as f32,
                        committee.y + row as f32
                    ));
                }
            }
        }
        grain.push_str(" f Q");
        let pdf = PdfDocument::from_bytes(page_bytes(&grain, FRAME, &[])).unwrap();
        assert!(redrawn(&pdf, &[the_committee(&pdf)]).is_empty());
    }

    #[test]
    fn a_line_with_a_word_on_blank_paper_is_not_redrawn() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let mut row = the_committee(&pdf);
        row.push(word_at("met", Rect::new(300.0, 300.0, 30.0, 12.0)));
        assert!(redrawn(&pdf, &[row]).is_empty());
    }

    #[test]
    fn a_line_with_a_word_without_a_box_is_not_redrawn() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let mut row = the_committee(&pdf);
        row.push(OcrWordBox {
            text: "met".into(),
            bounds: [0.0; 4],
        });
        assert!(redrawn(&pdf, &[row]).is_empty());
    }

    /// A row with no word has no box to put on ink: it is no redrawn row, and it keeps the other rows out of
    /// no set.
    #[test]
    fn a_line_with_no_word_is_not_redrawn() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        assert_eq!(
            redrawn(&pdf, &[Vec::new(), the_committee(&pdf)]),
            [KEY.to_owned()].into()
        );
    }

    /// A word box of no area is no box: the row of it is no redrawn row wherever the box lies, though a box of
    /// one pixel wide lies on ink and over a flat ground.
    #[test]
    fn a_line_with_a_word_box_of_no_area_on_ink_is_not_redrawn() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let committee = box_of(&pdf, "committee");
        for step in 0..(committee.width * 2.0) as u32 {
            let x = (committee.x + step as f32 / 2.0) / 612.0;
            let thin = OcrWordBox {
                text: "committee".into(),
                bounds: [
                    x,
                    1.0 - (committee.y + committee.height) / 792.0,
                    x,
                    1.0 - committee.y / 792.0,
                ],
            };
            let row = vec![word_at("The", box_of(&pdf, "The")), thin];
            assert!(redrawn(&pdf, &[row]).is_empty(), "a box of no width at {x}");
        }
    }

    fn turned(degrees: i64) -> PdfDocument {
        let mut document = lopdf::Document::load_mem(&page_bytes("", FRAME, &[])).unwrap();
        let page_id = *document.get_pages().values().next().unwrap();
        document
            .get_object_mut(page_id)
            .unwrap()
            .as_dict_mut()
            .unwrap()
            .set("Rotate", degrees);
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    /// The word boxes are fractions of the upright page: on a turned page they lie in another frame, so the
    /// page gives no redrawn row.
    #[test]
    fn a_turned_page_gives_no_redrawn_row() {
        let upright = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let row = the_committee(&upright);
        assert!(!redrawn(&upright, std::slice::from_ref(&row)).is_empty(), "the control");
        assert!(redrawn(&turned(90), &[row]).is_empty());
    }

    /// A page turned by half a turn renders at the size of the upright page, with each word at the mirrored
    /// place: a read of that render gives boxes on its ink. The page is turned all the same, so no rule may
    /// take those boxes for fractions of the upright page.
    #[test]
    fn a_page_turned_by_half_a_turn_gives_no_redrawn_row_for_boxes_on_its_render() {
        let upright = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let mirrored = |word: &str| {
            let at = box_of(&upright, word);
            word_at(
                word,
                Rect::new(612.0 - at.x - at.width, 792.0 - at.y - at.height, at.width, at.height),
            )
        };
        let row = vec![mirrored("The"), mirrored("committee")];
        let half_turn = turned(180);
        let media = upright_media_box(&half_turn, 0);
        assert!(media.is_none(), "the control: the page is no upright page");
        let rasters =
            xberg_native_pdf::rendering::render_text_ink_rasters(&half_turn, 0, INK_PROOF_DPI, WORKING_BYTES, || false)
                .unwrap()
                .unwrap();
        let on_ink = rows_on_glyph_ink_alone(
            &rasters,
            Rect::new(0.0, 0.0, 612.0, 792.0),
            [(
                "the committee".to_owned(),
                row.iter()
                    .map(|word| LineBox {
                        left: word.bounds[0] * 612.0,
                        right: word.bounds[2] * 612.0,
                        top: (1.0 - word.bounds[3]) * 792.0,
                        bottom: (1.0 - word.bounds[1]) * 792.0,
                    })
                    .collect(),
            )],
        );
        assert!(
            !on_ink.is_empty(),
            "the control: the boxes lie on the ink of the turned render"
        );
        assert!(redrawn(&half_turn, &[row]).is_empty());
    }

    /// Two rows of one text are one key: the key is in the set only when both rows read ink alone.
    #[test]
    fn two_lines_of_one_text_are_redrawn_only_when_both_are_on_ink() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let on_ink = the_committee(&pdf);
        let mut off_ink = on_ink.clone();
        off_ink.push(word_at("met", Rect::new(300.0, 300.0, 30.0, 12.0)));
        let mut twin = on_ink.clone();
        for word in &mut twin {
            word.bounds = [0.4, 0.4, 0.5, 0.45];
        }
        assert_eq!(
            redrawn(&pdf, &[on_ink.clone(), on_ink.clone()]),
            [KEY.to_owned()].into(),
            "the control: two rows on ink"
        );
        assert!(redrawn(&pdf, &[on_ink, twin]).is_empty());
        assert!(redrawn(&pdf, &[off_ink]).is_empty());
    }

    /// The key is out when the first row of its text fails, whatever the last row does.
    #[test]
    fn two_lines_of_one_text_are_not_redrawn_when_the_first_is_off_ink() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let on_ink = the_committee(&pdf);
        let mut twin = on_ink.clone();
        for word in &mut twin {
            word.bounds = [0.4, 0.4, 0.5, 0.45];
        }
        assert!(redrawn(&pdf, &[twin, on_ink]).is_empty());
    }

    /// A row whose words all spell the layer words under them reads no mark as letters: the text passes of the
    /// band pairing decide it, and the page is not rendered for it.
    #[test]
    fn a_line_that_spells_the_layer_words_under_it_is_not_redrawn() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let spelled = vec![
            word_at("*****", box_of(&pdf, "*****")),
            word_at("The", box_of(&pdf, "The")),
            word_at("committee", box_of(&pdf, "committee")),
        ];
        assert!(redrawn(&pdf, &[spelled]).is_empty());
        assert_eq!(
            redrawn(&pdf, &[the_committee(&pdf)]),
            [KEY.to_owned()].into(),
            "the control"
        );
    }

    /// A layer row `Page 7.` with more glyphs beside it, whose font maps them to `mapped`: the layer does not
    /// hold what they draw.
    fn page_seven_beside_glyphs_mapped_to(mapped: &str) -> PdfDocument {
        let row = "BT /F1 12 Tf 72 740 Td (Page 7.) Tj ET";
        let glyphs: Vec<(i32, i32, i32)> = (0..7).map(|at| (144 + 8 * at, 740, 12)).collect();
        let bytes = page_bytes("", row, &glyphs);
        let (old, new) = (b"<0044> <0000>".as_slice(), format!("<0044> <{mapped}>"));
        let at = bytes
            .windows(old.len())
            .position(|part| part == old)
            .expect("the map of the font");
        let mut bytes = bytes;
        bytes[at..at + old.len()].copy_from_slice(new.as_bytes());
        PdfDocument::from_bytes(bytes).unwrap()
    }

    /// The page text the band pass gives for the layer rows in the top margin of `pdf` and one read row.
    fn page_text(pdf: &PdfDocument, row: &[OcrWordBox]) -> String {
        use super::super::super::document::{PlainOcrRows, band_lines_to_put_first, text_with_layer_first};
        let lines = pdf.extract_text_lines(0).unwrap();
        let margin: Vec<&str> = lines
            .iter()
            .filter(|line| line.words.first().is_some_and(|word| word.bbox.y > 720.0))
            .map(|line| line.text.as_str())
            .collect();
        assert!(!margin.is_empty(), "the control: the layer has a row in the margin");
        let read = row.iter().map(|word| &*word.text).collect::<Vec<_>>().join(" ");
        let keys = redrawn(pdf, &[row.to_vec()]);
        band_lines_to_put_first(&margin.join("\n"), &read, PlainOcrRows::every(), &keys)
            .map_or_else(|| read.clone(), |first| text_with_layer_first(&read, &first))
    }

    /// A mark in the layer row does not account for a word anywhere in the read: `Page 7 Details` beside the
    /// layer row `Page 7.` keeps `Details`, on paper and on glyphs that the layer cannot spell.
    #[test]
    fn a_read_word_that_the_layer_row_lacks_stays_though_the_row_has_a_mark() {
        for mapped in ["0020", "0007", "E000"] {
            let pdf = page_seven_beside_glyphs_mapped_to(mapped);
            let page_seven = [word_at("Page", box_of(&pdf, "Page")), word_at("7", box_of(&pdf, "7."))];
            for details in [Rect::new(143.0, 736.0, 58.0, 15.0), Rect::new(300.0, 736.0, 58.0, 15.0)] {
                let mut row = page_seven.to_vec();
                row.push(word_at("Details", details));
                let text = page_text(&pdf, &row);
                assert!(text.contains("Details"), "{mapped} at {}: {text:?}", details.x);
            }
        }
    }

    /// A read row that joins two layer rows leaves once, and both layer rows print.
    #[test]
    fn a_read_row_over_two_layer_rows_leaves_and_both_layer_rows_print() {
        let apart = format!("{FRAME}\nBT /F1 12 Tf 460 736 Td (Page 7) Tj ET");
        let pdf = PdfDocument::from_bytes(page_bytes("", &apart, &[])).unwrap();
        let row = [
            word_at("AERIS", box_of(&pdf, "*****")),
            word_at("Header", box_of(&pdf, "Header")),
            word_at("Page", box_of(&pdf, "Page")),
            word_at("7", box_of(&pdf, "7")),
        ];
        let text = page_text(&pdf, &row);
        for word in ["Header", "Page 7"] {
            assert_eq!(text.matches(word).count(), 1, "{word}: {text:?}");
        }
        assert!(!text.contains("AERIS"), "{text:?}");
    }

    /// A layer row with no mark accounts for no other letter of the read.
    #[test]
    fn a_read_word_with_more_letters_than_a_layer_word_without_marks_is_not_redrawn() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let mut row = the_committee(&pdf);
        assert_eq!(
            redrawn(&pdf, std::slice::from_ref(&row)),
            [KEY.to_owned()].into(),
            "the control"
        );
        row[2].text = "aaaaaacommittee".into();
        assert!(redrawn(&pdf, &[row]).is_empty());
    }

    /// Marks of the layer under a white fill draw no ink: a read of letters there is not a read of them.
    #[test]
    fn a_line_over_layer_marks_under_a_fill_is_not_redrawn() {
        let upright = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let stars = box_of(&upright, "*****");
        let fill = format!(
            "{FRAME}\nq 1 g {} {} {} {} re f Q",
            stars.x - 1.0,
            stars.y - 1.0,
            stars.width + 2.0,
            stars.height + 2.0
        );
        let pdf = PdfDocument::from_bytes(page_bytes("", &fill, &[])).unwrap();
        assert!(redrawn(&pdf, &[the_committee(&pdf)]).is_empty());
    }

    /// A word box of no height is no box, though it lies on the glyphs of its word.
    #[test]
    fn a_line_with_a_word_box_of_no_height_is_not_redrawn() {
        let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
        let committee = box_of(&pdf, "committee");
        for step in 0..(committee.height * 2.0) as u32 {
            let mut row = the_committee(&pdf);
            let y = 1.0 - (committee.y + step as f32 / 2.0) / 792.0;
            row[2].bounds[1] = y;
            row[2].bounds[3] = y;
            assert!(redrawn(&pdf, &[row]).is_empty(), "a box of no height at {y}");
        }
    }

    fn with_page_boxes(media: [i64; 4], crop: Option<[i64; 4]>) -> PdfDocument {
        let mut document = lopdf::Document::load_mem(&page_bytes("", FRAME, &[])).unwrap();
        let page_id = *document.get_pages().values().next().unwrap();
        let page = document.get_object_mut(page_id).unwrap().as_dict_mut().unwrap();
        page.set(
            "MediaBox",
            media.iter().map(|&v| v.into()).collect::<Vec<lopdf::Object>>(),
        );
        if let Some(crop) = crop {
            page.set(
                "CropBox",
                crop.iter().map(|&v| v.into()).collect::<Vec<lopdf::Object>>(),
            );
        }
        let mut bytes = Vec::new();
        document.save_to(&mut bytes).unwrap();
        PdfDocument::from_bytes(bytes).unwrap()
    }

    /// The word boxes are fractions of the raster of the media box: a crop box puts them in another frame.
    #[test]
    fn a_cropped_page_gives_no_redrawn_row() {
        let upright = with_page_boxes([0, 0, 612, 792], Some([0, 0, 612, 792]));
        let row = the_committee(&upright);
        assert!(!redrawn(&upright, std::slice::from_ref(&row)).is_empty(), "the control");
        assert!(redrawn(&with_page_boxes([0, 0, 612, 792], Some([0, 0, 600, 780])), &[row]).is_empty());
    }

    /// A media box that does not start at the origin shifts the frame of the boxes as well. The vertical shift
    /// is a third of the line height, so the read words still own the layer words under them. ~keep
    #[test]
    fn a_page_whose_media_box_is_off_the_origin_gives_no_redrawn_row() {
        let upright = with_page_boxes([0, 0, 612, 792], None);
        let row = the_committee(&upright);
        assert!(!redrawn(&upright, std::slice::from_ref(&row)).is_empty(), "the control");
        assert!(redrawn(&with_page_boxes([0, 4, 612, 796], None), std::slice::from_ref(&row)).is_empty());
        assert!(redrawn(&with_page_boxes([10, 0, 622, 792], None), &[row]).is_empty());
    }
}

/// Only the page that the band pass keeps, and that is read from its whole raster, is proved for redrawn rows.
#[cfg(ocr_native)]
#[test]
fn only_a_page_kept_for_its_band_and_read_whole_is_proved_for_redrawn_rows() {
    use crate::core::config::PdfConfig;
    use ink_ownership::{WORKING_BYTES, native_word_boxes, page_bytes};
    let pdf = PdfDocument::from_bytes(page_bytes("", FRAME, &[])).unwrap();
    let word = |text: &str| {
        let placed = native_word_boxes(&pdf)
            .into_iter()
            .find(|(word, _)| word == text)
            .map(|(_, placed)| placed)
            .expect("the page draws the word");
        crate::types::internal::OcrWordBox {
            text: text.into(),
            bounds: [
                placed.x / 612.0,
                1.0 - (placed.y + placed.height) / 792.0,
                (placed.x + placed.width) / 612.0,
                1.0 - placed.y / 792.0,
            ],
        }
    };
    let mut marks = word("*****");
    marks.text = "AERIS".into();
    let lines = [vec![marks, word("The"), word("committee")]];
    let margins = |top, bottom| PdfConfig {
        top_margin_fraction: top,
        bottom_margin_fraction: bottom,
        ..Default::default()
    };
    let rows = |band_kept: &[u32], options: Option<&PdfConfig>| {
        redrawn_rows_of_read((&pdf, 0), (band_kept, 1), options, &lines, WORKING_BYTES, &|| false)
    };
    let committee: ahash::AHashSet<String> = [KEY.to_owned()].into();
    assert_eq!(rows(&[1], None), committee);
    assert_eq!(rows(&[3, 1], Some(&margins(None, None))), committee);
    assert_eq!(rows(&[1], Some(&margins(Some(0.0), Some(0.0)))), committee);
    assert!(rows(&[], None).is_empty(), "no page is kept");
    assert!(rows(&[2], None).is_empty(), "another page is kept");
    assert!(rows(&[1], Some(&margins(Some(0.0001), None))).is_empty());
    assert!(rows(&[1], Some(&margins(None, Some(0.0001)))).is_empty());
}
