use super::*;

#[test]
fn should_find_every_member_of_a_two_size_stack_past_a_single_marks_reach() {
    let segments = [
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.0, 3.0, 6.0, 102.6),
        stack_seg("\u{3c4}", 110.0, 3.7, 7.5, 104.2),
    ];
    assert_eq!(stack_of(&segments), [1, 2, 3]);
}

#[test]
fn should_not_stack_a_sub_and_a_sup_of_one_size_on_one_base() {
    let segments = [
        stack_seg("x", 100.0, 5.0, 10.0, 100.0),
        stack_seg("i", 105.0, 3.0, 7.0, 97.0),
        stack_seg("2", 105.0, 3.5, 7.0, 104.2),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_stack_a_footnote_marker_pair() {
    let segments = [
        stack_seg("word", 100.0, 20.0, 10.0, 100.0),
        stack_seg("1", 120.0, 3.5, 6.0, 104.2),
        stack_seg("2", 123.5, 3.5, 6.0, 104.2),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_take_a_list_marker_as_a_stack_member() {
    let segments = [
        stack_seg("A", 100.0, 6.0, 10.0, 100.0),
        stack_seg("\u{2022}", 106.0, 3.0, 7.0, 104.2),
        stack_seg("1", 109.0, 3.0, 5.0, 104.2),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_stack_the_scripts_of_a_chemical_formula() {
    let water = [
        stack_seg("H", 100.0, 7.0, 10.0, 100.0),
        stack_seg("2", 107.0, 3.5, 7.0, 98.5),
        stack_seg("O", 110.5, 7.0, 10.0, 100.0),
    ];
    assert!(stack_of(&water).is_empty());
    let sulfate = [
        stack_seg("SO", 100.0, 14.0, 10.0, 100.0),
        stack_seg("4", 114.0, 3.5, 7.0, 98.5),
        stack_seg("2\u{2212}", 114.0, 6.0, 5.0, 103.0),
    ];
    assert!(stack_of(&sulfate).is_empty());
}

#[test]
fn should_not_stack_a_lone_raised_mark() {
    let segments = [
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("tail", 107.0, 20.0, 10.0, 100.0),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_end_a_stack_where_a_member_is_not_smaller_than_the_base() {
    let segments = [
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.0, 3.0, 6.0, 102.6),
        stack_seg("d", 110.0, 5.0, 10.0, 100.0),
        stack_seg("2", 115.0, 3.0, 6.0, 104.2),
    ];
    assert_eq!(stack_of(&segments), [1, 2]);
}

#[test]
fn should_not_stack_the_body_that_follows_a_large_operator() {
    let segments = [
        stack_seg("\u{2211}", 100.0, 12.0, 16.0, 100.0),
        stack_seg("k", 112.0, 4.0, 10.0, 97.0),
        stack_seg("km", 116.0, 9.0, 7.0, 98.0),
        stack_seg("!", 125.0, 3.0, 10.0, 103.0),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_stack_text_set_on_the_line_after_a_large_bracket() {
    let segments = [
        stack_seg(")", 100.0, 4.0, 15.0, 100.0),
        stack_seg("2", 104.0, 6.0, 12.0, 101.0),
        stack_seg("\u{2212}", 110.0, 4.0, 7.0, 106.4),
        stack_seg("m", 114.0, 4.0, 7.0, 106.4),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_not_take_the_closing_piece_of_a_large_bracket_as_a_stack_member() {
    let segments = [
        stack_seg("\u{b5}", 100.0, 5.0, 10.0, 100.0),
        stack_seg("\u{239e}", 105.2, 2.2, 4.97, 104.1),
        stack_seg("2", 107.8, 4.0, 8.0, 104.1),
    ];
    assert!(stack_of(&segments).is_empty());
}

#[test]
fn should_place_stack_members_listed_ahead_of_their_base_directly_after_it() {
    let segments = vec![
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.0, 3.0, 6.0, 102.6),
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("tail", 112.0, 20.0, 10.0, 100.0),
    ];
    assert_eq!(stack_texts(segments), ["e", "c", "1", "tail"]);
}

#[test]
fn should_read_the_lowered_members_of_a_stack_before_the_raised_ones() {
    let segments = vec![
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("\u{3b8}", 104.0, 3.0, 7.0, 96.8),
        stack_seg("c", 104.5, 3.0, 7.5, 104.2),
        stack_seg("1", 107.5, 3.0, 5.0, 103.0),
        stack_seg("tail", 112.0, 20.0, 10.0, 100.0),
    ];
    assert_eq!(stack_texts(segments), ["e", "\u{3b8}", "c", "1", "tail"]);
}

#[test]
fn should_leave_a_page_without_a_stack_in_its_order() {
    let segments = vec![
        stack_seg("x", 100.0, 5.0, 10.0, 100.0),
        stack_seg("2", 105.0, 3.5, 7.0, 104.2),
        stack_seg("y", 109.0, 5.0, 10.0, 100.0),
    ];
    assert_eq!(stack_texts(segments), ["x", "2", "y"]);
}

#[test]
fn should_keep_a_stack_in_one_paragraph_when_its_lowered_member_is_listed_last() {
    let lines = vec![
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.5, 3.0, 5.0, 103.0),
        stack_seg("\u{3b8}", 104.5, 3.0, 7.0, 95.8),
        stack_seg("tail", 112.0, 20.0, 10.0, 100.0),
    ];
    assert_eq!(blocks_to_paragraphs(lines, &[], &[]).len(), 1);
}

#[test]
fn should_mark_the_members_of_a_stack_listed_ahead_of_its_base_as_scripts_on_one_row() {
    let segments = vec![
        stack_seg("c", 104.0, 3.0, 7.5, 104.2),
        stack_seg("1", 107.0, 3.0, 6.0, 102.6),
        stack_seg("e", 100.0, 4.0, 10.0, 100.0),
        stack_seg("\u{3c4}", 110.0, 3.7, 7.5, 104.2),
    ];
    let paragraphs = segments_to_paragraphs(segments, &[], &[], &TextRepairWitnesses::default());
    assert_eq!(paragraphs.len(), 1);
    let document = crate::pdf::structure::assembly::assemble_internal_document(
        vec![paragraphs],
        &[],
        None,
        &[],
        &Default::default(),
    );
    assert_eq!(document.elements.len(), 1);
    assert_eq!(document.elements[0].text, "ec1\u{3c4}");
    assert!(
        !document.elements[0].annotations.is_empty(),
        "the stack members carry sub/superscript markup"
    );
}

#[test]
fn should_place_and_rediscover_a_stack_of_eight_members_followed_by_a_span() {
    let mut segments = long_stack(8);
    segments.push(stack_seg("tail", 200.0, 20.0, 10.0, 100.0));
    let placed = place_script_stacks_after_bases(segments);
    assert_eq!(script_stack_members(&placed, 0), (1..=8).collect::<Vec<_>>());
    assert_eq!(placed[9].text, "tail");
}

#[test]
fn should_leave_a_stack_of_nine_members_followed_by_a_span_unplaced_and_unmarked() {
    let mut segments = long_stack(9);
    segments.push(stack_seg("tail", 200.0, 20.0, 10.0, 100.0));
    let before: Vec<String> = segments.iter().map(|segment| segment.text.clone()).collect();
    assert!(script_stack_members(&segments, 0).is_empty());
    assert_eq!(stack_texts(segments), before);
}

#[test]
fn should_place_a_fraction_in_an_exponent_in_its_reading_order_without_a_stack() {
    let segments = vec![
        stack_seg("x", 100.0, 5.0, 10.0, 100.0),
        stack_seg("\u{2212}", 105.0, 3.0, 7.0, 104.0),
        stack_seg("1", 108.5, 3.0, 5.0, 107.0),
        stack_seg("2", 108.5, 3.0, 5.0, 101.5),
        stack_seg("tail", 113.0, 20.0, 10.0, 100.0),
    ];
    assert!(stack_of(&segments).is_empty());
    assert_eq!(stack_texts(segments), ["x", "\u{2212}", "1", "2", "tail"]);
}

#[test]
fn should_mark_every_member_of_a_stack_of_eight_members_and_none_of_nine() {
    let mut eight = long_stack(8);
    eight.push(stack_seg("tail", 200.0, 20.0, 10.0, 100.0));
    assert_eq!(marked_script_chars(eight), 8);
    let mut nine = long_stack(9);
    nine.push(stack_seg("tail", 200.0, 20.0, 10.0, 100.0));
    assert_eq!(marked_script_chars(nine), 0);
}

#[test]
fn should_keep_the_plus_of_a_subscript_out_of_the_exponent_of_its_base() {
    use crate::types::AnnotationKind::{Subscript, Superscript};
    let segments = vec![
        stack_seg("\u{3b3}", 100.0, 7.0, 10.0, 100.0),
        stack_seg("j", 107.0, 3.0, 6.0, 104.3),
        stack_seg("K", 107.2, 4.6, 6.0, 96.0),
        stack_seg("+", 111.9, 3.0, 4.2, 97.5),
        stack_seg("tail", 120.0, 20.0, 10.0, 100.0),
    ];
    let (text, runs) = marked_script_runs(segments);
    assert!(text.replace(' ', "").starts_with("\u{3b3}jK+"), "{text:?}");
    assert_eq!(
        runs,
        [
            ("j".to_string(), Superscript),
            ("K".to_string(), Subscript),
            ("+".to_string(), Superscript)
        ]
    );
}

#[test]
fn should_keep_an_exponent_before_a_subscript_that_starts_after_it() {
    use crate::types::AnnotationKind::{Subscript, Superscript};
    let segments = vec![
        stack_seg("E", 100.0, 8.67, 11.96, 100.0),
        stack_seg("n", 109.37, 5.14, 7.97, 104.34),
        stack_seg("C", 114.31, 4.98, 9.96, 97.01),
        // The tail sits 5.7pt after the stack. At 10pt or more it would be a column to the right, and a
        // tail on the baseline of the stack does not rise a font size above it, so it would not join.
        stack_seg("tail", 125.0, 20.0, 11.96, 100.0),
    ];
    let (text, runs) = marked_script_runs(segments);
    assert!(text.replace(' ', "").starts_with("EnC"), "{text:?}");
    assert_eq!(runs, [("n".to_string(), Superscript), ("C".to_string(), Subscript)]);
}

/// #4499: a tail 10pt or more to the right of a stack, on the baseline of the stack, is beside it and
/// does not start a font size above it. It is a paragraph of its own and joins the stack only by the
/// continuation merge, which a column break the line grouper made keeps apart.
#[test]
fn a_tail_ten_points_right_of_a_stack_on_its_baseline_is_a_paragraph_of_its_own() {
    let segments = vec![
        stack_seg("E", 100.0, 8.67, 11.96, 100.0),
        stack_seg("n", 109.37, 5.14, 7.97, 104.34),
        stack_seg("C", 114.31, 4.98, 9.96, 97.01),
        stack_seg("tail", 130.0, 20.0, 11.96, 100.0),
    ];
    let paragraphs = segments_to_paragraphs(segments, &[], &[], &TextRepairWitnesses::default());

    assert_eq!(paragraphs.len(), 2, "the tail stands beside the stack");
}

#[test]
fn isolated_folio_header_preserves_heading_and_adjacent_prose() {
    let mut folio = seg_at("1116", 60.0, 691.0, 11.0, false);
    folio.width = 23.0;
    let mut title = seg_at("A. B. Author and C. D. Writer", 106.0, 691.0, 11.0, false);
    title.is_italic = true;
    let header = para(vec![line(vec![folio]), line(vec![title])]);
    let body = positioned_para(
        "ation. The previous section continues here and develops the same argument with more examples and observations.",
        60.0,
        660.0,
    );
    let mut heading = positioned_para("Discussion", 60.0, 600.0);
    heading.heading_level = Some(2);
    let mut page = vec![header, body, heading];

    let mut title_page = page.clone();
    title_page[0].heading_level = Some(1);
    classify_isolated_folio_header(&mut title_page, PageBandFrame::from_height(738.0));
    assert_eq!(title_page[0].layout_class, None);
    assert_eq!(title_page[0].heading_level, Some(1));

    let mut ordinary_page = page.clone();
    ordinary_page[0].lines[1].segments[0].is_italic = false;
    classify_isolated_folio_header(&mut ordinary_page, PageBandFrame::from_height(738.0));
    assert_eq!(ordinary_page[0].layout_class, None);

    let mut numbered_entry = page.clone();
    numbered_entry[0].lines[1].segments[0].text = "The Nature of Dynamic Capabilities".into();
    classify_isolated_folio_header(&mut numbered_entry, PageBandFrame::from_height(738.0));
    assert_eq!(numbered_entry[0].layout_class, None);
    assert_eq!(numbered_entry[0].heading_level, None);
    assert_eq!(numbered_entry[0].lines[0].segments[0].text, "1116");
    assert_eq!(
        numbered_entry[0].lines[1].segments[0].text,
        "The Nature of Dynamic Capabilities"
    );

    let mut without_page_geometry = page.clone();
    merge_native_continuations(&mut without_page_geometry, &[], None);
    assert_eq!(without_page_geometry.len(), 2);
    assert_eq!(without_page_geometry[0].lines.len(), 3);

    merge_native_continuations(&mut page, &[], Some(PageBandFrame::from_height(738.0)));
    assert_eq!(page.len(), 3);
    assert_eq!(page[0].layout_class, Some(LayoutHintClass::PageHeader));
    assert_eq!(page[1].text, title_page[1].text);
    assert_eq!(page[1].layout_class, None);
    assert_eq!(page[2].heading_level, Some(2));
}

#[cfg(feature = "layout-detection")]
#[test]
fn isolated_folio_header_rendering_obeys_include_headers() {
    let body = "ation. The previous section continues here and develops the same argument with more examples and observations.";
    let title = "A. B. Author and C. D. Writer";
    let mut folio = seg_at("1116", 60.0, 691.0, 11.0, false);
    folio.width = 23.0;
    let mut author = seg_at(title, 106.0, 691.0, 11.0, false);
    author.width = 164.0;
    author.is_italic = true;
    let layout = [super::super::super::types::PageLayoutResult {
        page_width_pts: 564.0,
        page_height_pts: 738.0,
        page_origin_pts: (0.0, 0.0),
    }];
    for include_headers in [false, true] {
        let document = extract_document_structure_from_segments(
            vec![vec![
                folio.clone(),
                author.clone(),
                seg_at(body, 60.0, 660.0, 10.0, false),
            ]],
            SegmentStructureConfig {
                k_clusters: 1,
                tables: &[],
                outline_entries: &[],
                strip_repeating_text: false,
                include_headers,
                include_footers: false,
                include_footnotes: false,
                include_watermarks: false,
                used_structure_tree: false,
                ocr_text: false,
                image_positions: &[],
                images: None,
                inject_placeholders: false,
                layout_hints: None,
                allow_single_column: true,
                cancel_token: None,
                layout_images: None,
                layout_results: Some(&layout),
                table_model: crate::core::config::layout::TableModel::Disabled,
                table_overlap_preference: crate::core::config::layout::TableOverlapPreference::Content,
                acceleration: None,
                session_thread_budget: 0,
                split_at_formula_regions: false,
            },
        )
        .expect("native structure extraction succeeds");
        let markdown = crate::rendering::render_markdown(&document);
        assert_eq!(
            markdown.matches(title).count(),
            usize::from(include_headers),
            "{markdown}"
        );
        assert_eq!(markdown.matches(body).count(), 1, "{markdown}");
        assert!(
            document
                .elements
                .iter()
                .any(|element| { element.layer == crate::types::ContentLayer::Header && element.text.contains(title) })
        );
    }
}

#[cfg(feature = "layout-detection")]
#[test]
fn isolated_folio_header_does_not_exempt_model_classified_first_paragraph() {
    let mut page = vec![positioned_para("An ordinary first paragraph.", 60.0, 690.0)];
    let mut hint = LayoutHint {
        class_name: LayoutHintClass::PageHeader,
        confidence: 0.95,
        left: 55.0,
        bottom: 685.0,
        right: 270.0,
        top: 710.0,
    };
    super::super::super::layout_classify::annotate_layout_classes(&mut page, std::slice::from_ref(&hint), 0.5, 0.2);
    assert_eq!(page[0].layout_class, Some(LayoutHintClass::PageHeader));

    let accepted = merge_native_continuations(&mut page, &[], Some(PageBandFrame::from_height(738.0)));
    assert_eq!(accepted, None);
    hint.class_name = LayoutHintClass::Text;
    annotate_native_layout_classes(&mut page, &[hint], accepted);
    assert_eq!(page[0].layout_class, Some(LayoutHintClass::Text));
}

/// An exact 50/50 split between two heading levels at one font size must resolve to the lower
/// level; the tally used to iterate a randomly seeded `HashMap`, so the winner changed per process.
#[test]
fn heading_map_breaks_a_level_tie_toward_the_lower_level() {
    let pages = vec![vec![
        role_seg("A", 18.0, true, Some(2)),
        role_seg("B", 18.0, true, Some(1)),
        role_seg("C", 18.0, true, Some(2)),
        role_seg("D", 18.0, true, Some(1)),
    ]];
    let map = build_heading_map_from_assigned_roles(&pages);
    assert_eq!(map, vec![(18.0, Some(1))]);
}

#[test]
fn most_frequent_level_prefers_the_higher_count_then_the_lower_level() {
    assert_eq!(most_frequent_level([3, 2, 3, 2]), Some((2, 2)));
    assert_eq!(most_frequent_level([1, 4, 4, 1, 3, 3]), Some((1, 2)));
    assert_eq!(most_frequent_level([2, 5, 5]), Some((5, 2)));
    assert_eq!(most_frequent_level([]), None);
}

#[test]
fn linked_footnote_marks_only_the_witnessed_paragraph() {
    let mut figure = positioned_footnote_paragraph("Figure label", (230.0, 74.0, 290.0, 82.0), 8.0, false);
    figure.layout_class = Some(LayoutHintClass::Caption);
    let mut table = positioned_footnote_paragraph("Table cell", (230.0, 62.0, 290.0, 70.0), 8.0, false);
    table.layout_class = Some(LayoutHintClass::Table);
    let mut page = vec![
        linked_footnote_reference("2", true),
        positioned_footnote_paragraph("Ordinary low body", (70.0, 95.0, 170.0, 103.0), 8.0, false),
        linked_footnote_text(),
        figure,
        table,
    ];
    let before = page.iter().map(paragraph_text_raw).collect::<Vec<_>>();
    linked_footnote::classify(
        &mut page,
        false,
        || Some(xberg_native_pdf::geometry::Rect::new(70.0, 90.0, 144.0, 0.5)),
        || Some(vec![]),
        linked_footnote::PageRegions {
            page_number: 1,
            tables: &[],
            hints: &[],
        },
        &HyphenWitnesses::default(),
    );
    assert_eq!(page.iter().map(paragraph_text_raw).collect::<Vec<_>>(), before);
    assert_eq!(page[2].layout_class, Some(LayoutHintClass::Footnote));
    assert_eq!(page.iter().filter(|paragraph| paragraph.is_page_furniture).count(), 1);
    assert!(page[2].is_page_furniture);
}

#[test]
fn linked_footnote_preserves_opt_in_and_unproven_references() {
    use xberg_native_pdf::geometry::Rect;

    let rule = Some(Rect::new(70.0, 90.0, 144.0, 0.5));
    for (label, references, separator, include, hints) in [
        (
            "include",
            vec![linked_footnote_reference("2", true)],
            rule,
            true,
            vec![],
        ),
        (
            "no rule",
            vec![linked_footnote_reference("2", true)],
            None,
            false,
            vec![],
        ),
        (
            "wrong number",
            vec![linked_footnote_reference("12", true)],
            rule,
            false,
            vec![],
        ),
        (
            "same baseline",
            vec![linked_footnote_reference("2", false)],
            rule,
            false,
            vec![],
        ),
        (
            "off axis",
            vec![linked_footnote_reference("2", true)],
            Some(Rect::new(74.0, 90.0, 144.0, 0.5)),
            false,
            vec![],
        ),
        (
            "ambiguous reference",
            vec![linked_footnote_reference("2", true); 2],
            rule,
            false,
            vec![],
        ),
        (
            "figure overlap",
            vec![linked_footnote_reference("2", true)],
            rule,
            false,
            vec![LayoutHint {
                class_name: LayoutHintClass::Picture,
                confidence: 1.0,
                left: 60.0,
                bottom: 65.0,
                right: 180.0,
                top: 90.0,
            }],
        ),
        (
            "table overlap",
            vec![linked_footnote_reference("2", true)],
            rule,
            false,
            vec![LayoutHint {
                class_name: LayoutHintClass::Table,
                confidence: 1.0,
                left: 60.0,
                bottom: 65.0,
                right: 180.0,
                top: 90.0,
            }],
        ),
    ] {
        let mut page = references;
        page.push(linked_footnote_text());
        let before = page.iter().map(paragraph_text_raw).collect::<Vec<_>>();
        linked_footnote::classify(
            &mut page,
            include,
            || {
                assert!(!include, "include_footnotes must avoid querying the separator");
                separator
            },
            || Some(vec![]),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &hints,
            },
            &HyphenWitnesses::default(),
        );
        assert_eq!(
            page.iter().map(paragraph_text_raw).collect::<Vec<_>>(),
            before,
            "{label}"
        );
        assert!(page.iter().all(|paragraph| !paragraph.is_page_furniture), "{label}");
    }
}

#[test]
fn linked_footnote_counts_references_in_a_reordered_right_column() {
    let mut right_column = linked_footnote_reference("2", true);
    for segment in &mut right_column.lines[0].segments {
        segment.x += 250.0;
        segment.y += 20.0;
        segment.baseline_y += 20.0;
    }
    for also_in_left_column in [false, true] {
        let mut page = Vec::new();
        if also_in_left_column {
            page.push(linked_footnote_reference("2", true));
        }
        page.push(linked_footnote_text());
        page.push(right_column.clone());
        let before = page.iter().map(paragraph_text_raw).collect::<Vec<_>>();
        linked_footnote::classify(
            &mut page,
            false,
            || Some(xberg_native_pdf::geometry::Rect::new(70.0, 90.0, 144.0, 0.5)),
            || Some(vec![]),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &[],
            },
            &HyphenWitnesses::default(),
        );
        assert_eq!(page.iter().map(paragraph_text_raw).collect::<Vec<_>>(), before);
        assert_eq!(
            page[usize::from(also_in_left_column)].is_page_furniture,
            !also_in_left_column
        );
    }
}

#[test]
fn linked_footnote_requires_the_reference_body_above_the_rule() {
    use crate::types::document_structure::AnnotationKind;
    use xberg_native_pdf::geometry::Rect;

    for (reference_baseline, marked) in [(93.0, true), (88.0, false)] {
        let mut reference = linked_footnote_reference("2", true);
        let shift = reference_baseline - reference.lines[0].segments[0].baseline_y;
        for segment in &mut reference.lines[0].segments {
            segment.y += shift;
            segment.baseline_y += shift;
        }
        let hyphens = HyphenWitnesses::default();
        let (text, annotations) = super::super::super::assembly::extract_text_and_annotations(&reference, &hyphens);
        assert!(annotations.iter().any(|annotation| {
            annotation.kind == AnnotationKind::Superscript
                && text.get(annotation.start as usize..annotation.end as usize) == Some("2")
        }));
        let rule = Rect::new(70.0, 90.0, 144.0, 0.5);
        assert!(reference.lines[0].segments[1].baseline_y > rule.bottom());

        let mut page = vec![reference, linked_footnote_text()];
        linked_footnote::classify(
            &mut page,
            false,
            || Some(rule),
            || Some(vec![]),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &[],
            },
            &hyphens,
        );
        assert_eq!(
            page[1].is_page_furniture, marked,
            "reference baseline: {reference_baseline}"
        );
    }
}

#[test]
fn linked_footnote_checks_native_figures_without_image_export() {
    use xberg_native_pdf::geometry::Rect;

    for (paint, expected_images, marked) in [
        (
            "q 100 0 0 20 68 65 cm /Photo Do Q",
            Some(vec![Rect::new(68.0, 65.0, 100.0, 20.0)]),
            false,
        ),
        (
            "q 100 0 0 20 68 150 cm /Photo Do Q",
            Some(vec![Rect::new(68.0, 150.0, 100.0, 20.0)]),
            true,
        ),
        ("q 100 0 0 20 68 150 cm /Unknown Do Q", None, false),
    ] {
        let pdf = xberg_native_pdf::PdfDocument::from_bytes(linked_footnote_image_pdf(paint)).unwrap();
        assert_eq!(
            linked_footnote::page_separator(&pdf, 0),
            Some(Rect::new(70.0, 90.0, 144.0, 0.5))
        );
        assert_eq!(pdf.bounded_page_image_placements(0), expected_images, "{paint}");
        let mut page = vec![linked_footnote_reference("2", true), linked_footnote_text()];
        linked_footnote::classify(
            &mut page,
            false,
            || linked_footnote::page_separator(&pdf, 0),
            || pdf.bounded_page_image_placements(0),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &[],
            },
            &HyphenWitnesses::default(),
        );
        assert_eq!(page[1].is_page_furniture, marked, "{paint}");
    }
}

#[test]
fn linked_footnote_abstains_when_other_text_could_share_the_separator_column() {
    use xberg_native_pdf::geometry::Rect;

    let wrapped = positioned_footnote_paragraph(
        "A continuation beneath the first note",
        (75.0, 62.0, 169.0, 69.0),
        8.0,
        false,
    );
    let wide = positioned_footnote_paragraph(
        "A second note extends beyond the rule",
        (70.0, 43.0, 270.0, 57.0),
        8.0,
        false,
    );
    let straddling = positioned_footnote_paragraph(
        "A body line crosses the separator",
        (68.0, 88.0, 240.0, 99.0),
        8.0,
        false,
    );
    let indented = positioned_footnote_paragraph(
        "An indented continuation starts past the rule",
        (220.0, 60.0, 310.0, 69.0),
        8.0,
        false,
    );
    for other in [wrapped, wide, straddling, indented, linked_footnote_text()] {
        let mut paragraphs = [linked_footnote_reference("2", true), linked_footnote_text(), other];
        linked_footnote::classify(
            &mut paragraphs,
            false,
            || Some(Rect::new(70.0, 90.0, 144.0, 0.5)),
            || Some(vec![]),
            linked_footnote::PageRegions {
                page_number: 1,
                tables: &[],
                hints: &[],
            },
            &HyphenWitnesses::default(),
        );
        assert!(paragraphs.iter().all(|paragraph| !paragraph.is_page_furniture));
    }
}

#[test]
fn linked_footnote_abstains_when_the_furniture_budget_would_be_exceeded() {
    use xberg_native_pdf::geometry::Rect;

    let mut reference = linked_footnote_reference("2", true);
    reference.lines[0].segments[0].text = "Cited work".to_string();
    let mut paragraphs = [reference, linked_footnote_text()];
    linked_footnote::classify(
        &mut paragraphs,
        false,
        || Some(Rect::new(70.0, 90.0, 144.0, 0.5)),
        || Some(vec![]),
        linked_footnote::PageRegions {
            page_number: 1,
            tables: &[],
            hints: &[],
        },
        &HyphenWitnesses::default(),
    );
    assert!(paragraphs.iter().all(|paragraph| !paragraph.is_page_furniture));
    assert!(paragraphs.iter().all(|paragraph| paragraph.layout_class.is_none()));
}

#[tokio::test]
async fn linked_footnote_preserves_structure_and_respects_body_output_filter() {
    use crate::core::config::{ContentFilterConfig, OutputFormat};
    use crate::types::{ContentLayer, ExtractionMethod};
    use crate::{ExtractInput, ExtractionConfig, PdfBackend, PdfConfig, extract};

    const NOTE: &str = "A link to the cited work";
    let bytes = linked_footnote_image_pdf(concat!(
        "BT /F1 10 Tf 1 0 0 1 70 480 Tm (This page has ordinary body content before the citation.) Tj ET\n",
        "BT /F1 10 Tf 1 0 0 1 70 455 Tm (The paragraph continues with more context about the topic.) Tj ET\n",
        "BT /F1 10 Tf 1 0 0 1 70 330 Tm (The cited work is described here) Tj /F1 6.5 Tf 3 Ts (2) Tj ET\n",
        "BT /F1 6.5 Tf 1 0 0 1 70 74 Tm 4 Ts (2) Tj 0 Ts /F1 8 Tf 1 0 0 1 76 74 Tm (A link to the cited work) Tj ET\n",
    ));
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        for include in [false, true] {
            let config = ExtractionConfig {
                output_format: format.clone(),
                include_document_structure: true,
                ocr_mode: crate::OcrMode::Disabled,
                use_cache: false,
                pdf_options: Some(PdfConfig {
                    backend: PdfBackend::Native,
                    ..Default::default()
                }),
                content_filter: include.then(|| ContentFilterConfig {
                    include_footnotes: true,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let result = extract(
                ExtractInput::from_bytes(bytes.clone(), "application/pdf", None),
                &config,
            )
            .await
            .expect("unified extraction succeeds");
            assert!(
                result.errors.is_empty(),
                "{format:?}, include={include}: {:?}",
                result.errors
            );
            let [document] = result.results.as_slice() else {
                panic!("expected one extracted PDF")
            };
            assert_eq!(document.extraction_method, Some(ExtractionMethod::Native));
            assert!(document.content.contains("The cited work is described here"));
            assert_eq!(
                document.content.contains(NOTE),
                include,
                "{format:?}: {}",
                document.content
            );
            let structure = document.document.as_ref().expect("structured PDF output");
            let note_nodes = structure
                .nodes
                .iter()
                .filter(|node| node.content.text().is_some_and(|text| text.contains(NOTE)))
                .collect::<Vec<_>>();
            let [note] = note_nodes.as_slice() else {
                panic!("wanted one retained note for {format:?}, include={include}")
            };
            let expected = if include {
                ContentLayer::Body
            } else {
                ContentLayer::Footnote
            };
            assert_eq!(note.content_layer, expected, "{format:?}");
        }
    }
}

#[test]
fn a4_running_margins_are_page_furniture() {
    let pdf = issue_3650_page_box_pdf(595.0, 842.0);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments(595.0, 842.0, 40.0, 80.0, false),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "A4");
    }
}

#[test]
fn a4_landscape_running_margins_are_page_furniture() {
    let pdf = issue_3650_page_box_pdf(842.0, 595.0);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments(842.0, 595.0, 40.0, 80.0, false),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "A4 landscape");
    }
}

/// A CropBox can start above y = 0. The visible height alone is then not the band
/// origin: the footer sits just above the crop edge but far above y = 0, so a band
/// measured from zero misses it (GH#3650).
#[test]
fn a_crop_box_above_zero_keeps_running_margins() {
    let (width, top, bottom) = (612.0, 892.0, 100.0);
    let pdf = issue_3650_page_box_with_crop(width, bottom, top);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments_above_zero(width, top, bottom),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "crop box above zero");
    }
}

#[test]
fn a_cover_page_does_not_veto_running_margins() {
    let pdf = issue_3650_page_box_pdf(612.0, 792.0);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments(612.0, 792.0, 40.0, 80.0, true),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "cover page");
    }
}

#[test]
fn a_header_closer_to_the_body_is_running_furniture() {
    let pdf = issue_3650_page_box_pdf(612.0, 792.0);
    for (include_headers, include_footers) in [(false, false), (true, true)] {
        let document = issue_3650_document(
            &pdf,
            issue_3650_segments(612.0, 792.0, 64.0, 110.0, false),
            include_headers,
            include_footers,
        );
        assert_issue_3650_margins(&document, include_headers, include_footers, "lower header");
    }
}

/// A run-in list split keeps its content in `text` and leaves `lines` empty. A page
/// whose only body is such a list is still a substantive body page, so a running line
/// that is missing from it must not qualify on the remaining pages (GH#3650).
#[test]
fn a_run_in_list_body_page_counts_toward_running_margin_evidence() {
    let body = "The board reviewed the annual report and confirmed that every regional office met its sustainability targets this year.";
    let list = "The management board is authorised to exclude subscription rights: \
        to exclude fractional amounts from the shareholders' subscription right; \
        where the new shares are issued against cash contributions at market price;";
    let mut pages: Vec<Vec<PdfParagraph>> = (0..6)
        .map(|index| {
            let mut paragraph = outline_para(if index == 5 { list } else { body });
            paragraph.block_bbox = Some((50.0, 400.0, 500.0, 420.0));
            // A split fragment takes its box from its own segments, so they sit inside the block.
            let segment = &mut paragraph.lines[0].segments[0];
            (segment.x, segment.y, segment.width) = (50.0, 400.0, 450.0);
            if index == 5 {
                // The only substantive body on this page carries no margin line.
                return vec![paragraph];
            }
            let mut header = outline_para("ACME Operations Manual");
            header.block_bbox = Some((50.0, 740.0, 400.0, 760.0));
            vec![header, paragraph]
        })
        .collect();

    split_colon_semicolon_run_in_lists(&mut pages);
    assert!(
        pages[5].iter().all(|paragraph| paragraph.lines.is_empty()),
        "the run-in list body page stores its content in text only"
    );

    classify_running_margin_regions(&mut pages, &[PageBandFrame::from_height(792.0); 6], false, false, None);

    for (page_index, page) in pages.iter().enumerate() {
        for paragraph in page {
            assert_ne!(
                paragraph.layout_class,
                Some(LayoutHintClass::PageHeader),
                "page {}: a substantive page without the line vetoes the running header",
                page_index + 1
            );
        }
    }
}

/// The classifier itself, with the page heights the native path supplies, must mark
/// every page's margin line; the output tests above could otherwise hide a missed
/// page behind the short-furniture deletion.
#[test]
fn every_page_margin_line_is_classified_as_furniture() {
    for (width, height, cover, label) in [
        (595.0, 842.0, false, "A4"),
        (842.0, 595.0, false, "A4 landscape"),
        (612.0, 792.0, true, "cover page"),
    ] {
        for (include_headers, include_footers) in [(false, false), (true, true)] {
            let mut pages: Vec<Vec<PdfParagraph>> = issue_3650_segments(width, height, 40.0, 80.0, cover)
                .into_iter()
                .map(|segments| {
                    let gaps = compute_paragraph_gap_ys(&segments);
                    blocks_to_paragraphs(segments, &[], &gaps)
                })
                .collect();
            classify_running_margin_regions(
                &mut pages,
                &[PageBandFrame::from_height(height); 6],
                include_headers,
                include_footers,
                None,
            );

            for (page_index, page) in pages.iter().enumerate() {
                let header = page
                    .iter()
                    .find(|paragraph| paragraph_text_whitespace_collapsed(paragraph).contains("ACME Operations Manual"))
                    .unwrap_or_else(|| panic!("{label}: page {} has a header", page_index + 1));
                assert_eq!(
                    header.layout_class,
                    Some(LayoutHintClass::PageHeader),
                    "{label} page {}: header class",
                    page_index + 1
                );
                assert_eq!(
                    header.is_page_furniture,
                    !include_headers,
                    "{label} page {}: header furniture with include_headers={include_headers}",
                    page_index + 1
                );

                let footer = page
                    .iter()
                    .find(|paragraph| paragraph_text_whitespace_collapsed(paragraph).contains("ACME REPORT"))
                    .unwrap_or_else(|| panic!("{label}: page {} has a footer", page_index + 1));
                assert_eq!(
                    footer.layout_class,
                    Some(LayoutHintClass::PageFooter),
                    "{label} page {}: footer class",
                    page_index + 1
                );
                assert_eq!(
                    footer.is_page_furniture,
                    !include_footers,
                    "{label} page {}: footer furniture with include_footers={include_footers}",
                    page_index + 1
                );
            }
        }
    }
}
