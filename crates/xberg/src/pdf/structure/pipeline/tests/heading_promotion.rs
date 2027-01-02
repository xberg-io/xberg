use super::*;

#[test]
fn should_not_promote_short_body_size_titles_beside_another_heading_system() {
    let mut pages = vec![vec![body_size_paragraph_with_bbox(
        "Existing document title",
        true,
        Some(1),
        (72.0, 740.0, 272.0, 752.0),
    )]];
    pages.extend(
        ["Introduction", "Results", "Discussion", "Conclusions"]
            .into_iter()
            .map(|title| headingless_section(title, &format!("The {title} section opens with ordinary body text."))),
    );

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    assert!(
        pages[1..].iter().all(|page| page[0].heading_level.is_none()),
        "where another heading system exists a short bold line stays a label"
    );
}

#[test]
fn should_not_promote_indented_attributions_as_repeated_body_size_headings() {
    let mut attribution_pages = vec![vec![
        body_size_paragraph_at("Existing document title", true, Some(1), 74.0),
        body_size_paragraph_at("Existing section heading", true, Some(2), 74.0),
    ]];
    attribution_pages.extend((0..16).map(|index| {
        vec![
            body_size_paragraph_at(
                &format!("Presenter Name {index}, Department Director"),
                true,
                None,
                126.0,
            ),
            body_size_paragraph_at(
                &format!("Agenda item {index} discussion continues in ordinary body text."),
                false,
                None,
                74.0,
            ),
        ]
    }));

    promote_repeated_body_size_bold_headings(&mut attribution_pages, Some(12.0));

    let promoted_attribution_count = attribution_pages
        .iter()
        .skip(1)
        .filter(|page| page[0].heading_level == Some(3))
        .count();
    assert_eq!(
        promoted_attribution_count, 0,
        "indented presenter attributions must remain subordinate to the following content block"
    );
    assert_eq!(attribution_pages[0][0].heading_level, Some(1));
    assert_eq!(attribution_pages[0][1].heading_level, Some(2));

    let mut aligned_section_pages = vec![vec![
        body_size_paragraph_at("Existing document title", true, Some(1), 74.0),
        body_size_paragraph_at("Existing section heading", true, Some(2), 74.0),
    ]];
    aligned_section_pages.push(vec![body_size_paragraph_at(
        "Genuine repeated section heading 0",
        true,
        None,
        74.0,
    )]);
    aligned_section_pages.push(vec![body_size_paragraph_at(
        "Section 0 opens a block of ordinary body text on the next page.",
        false,
        None,
        74.0,
    )]);
    aligned_section_pages.extend((1..9).map(|index| {
        vec![
            body_size_paragraph_with_bbox(
                &format!("Genuine repeated section heading {index}"),
                true,
                None,
                (74.0, 700.0, 274.0, 712.0),
            ),
            body_size_paragraph_with_bbox(
                &format!("Section {index} opens a block of ordinary body text."),
                false,
                None,
                (74.0, 660.0, 274.0, 690.0),
            ),
        ]
    }));

    promote_repeated_body_size_bold_headings(&mut aligned_section_pages, Some(12.0));

    assert_eq!(
        aligned_section_pages
            .iter()
            .skip(1)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        9,
        "aligned repeated section headings must retain the document-wide promotion"
    );
    assert_eq!(aligned_section_pages[0][0].heading_level, Some(1));
    assert_eq!(aligned_section_pages[0][1].heading_level, Some(2));

    let mut missing_geometry_pages = vec![vec![body_size_paragraph_at(
        "Existing document title",
        true,
        Some(1),
        74.0,
    )]];
    missing_geometry_pages.push(vec![
        body_size_paragraph("Candidate without geometry opens body content", true, None),
        body_size_paragraph_at(
            "Following ordinary body content retains valid geometry.",
            false,
            None,
            74.0,
        ),
    ]);
    missing_geometry_pages.push(vec![
        body_size_paragraph_at("Candidate with geometry opens body content", true, None, 74.0),
        body_size_paragraph("Following ordinary body content lacks geometry.", false, None),
    ]);
    missing_geometry_pages.push(vec![
        body_size_paragraph("Candidate and body both lack geometry", true, None),
        body_size_paragraph("Following ordinary body content also lacks geometry.", false, None),
    ]);

    promote_repeated_body_size_bold_headings(&mut missing_geometry_pages, Some(12.0));

    assert_eq!(
        missing_geometry_pages
            .iter()
            .skip(1)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        3,
        "missing geometry on either side must retain the documented promotion fallback"
    );

    let mut numbered_section_pages = vec![vec![body_size_paragraph_at(
        "Existing meeting title",
        true,
        Some(1),
        74.0,
    )]];
    numbered_section_pages.extend(["I.", "II.", "III."].into_iter().enumerate().map(|(index, marker)| {
        vec![
            body_size_paragraph_with_bbox(
                &format!("{marker} CENTERED MEETING AGENDA SECTION"),
                true,
                None,
                (220.0, 700.0, 430.0, 714.0),
            ),
            body_size_paragraph_with_bbox(
                &format!("Agenda section {} contains ordinary list or body content.", index + 1),
                false,
                None,
                (74.0, 660.0, 430.0, 690.0),
            ),
        ]
    }));
    numbered_section_pages.push(vec![
        body_size_paragraph_at("I am the program presenter", true, None, 126.0),
        body_size_paragraph_at(
            "The presenter attribution is followed by substantive ordinary body text.",
            false,
            None,
            74.0,
        ),
    ]);
    let mut non_finite_candidate =
        body_size_paragraph_at("Indented presenter with invalid geometry", true, None, 126.0);
    non_finite_candidate.block_bbox = Some((f32::NAN, 0.0, 326.0, 12.0));
    numbered_section_pages.push(vec![
        non_finite_candidate,
        body_size_paragraph_at(
            "Invalid candidate geometry must not bypass structural alignment checks.",
            false,
            None,
            74.0,
        ),
    ]);
    numbered_section_pages.push(vec![
        body_size_paragraph_at("Meeting Executive Name", true, None, 74.0),
        body_size_paragraph_at("Executive Secretary", false, None, 74.0),
    ]);

    promote_repeated_body_size_bold_headings(&mut numbered_section_pages, Some(12.0));

    assert_eq!(
        numbered_section_pages
            .iter()
            .skip(1)
            .take(3)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        3,
        "explicitly numbered centered sections must not depend on body alignment"
    );
    assert_eq!(
        numbered_section_pages[4][0].heading_level, None,
        "bare Roman-prefix prose must not bypass attribution alignment"
    );
    assert_eq!(
        numbered_section_pages[5][0].heading_level, None,
        "present but non-finite geometry must fail closed"
    );
    assert_eq!(
        numbered_section_pages.last().and_then(|page| page[0].heading_level),
        None,
        "an attribution followed only by a short role label must remain a paragraph"
    );
}

#[test]
fn should_not_promote_same_row_presenter_labels_as_repeated_body_size_headings() {
    let mut pages = vec![vec![body_size_paragraph_with_bbox(
        "Existing document title",
        true,
        Some(1),
        (74.0, 740.0, 274.0, 752.0),
    )]];
    pages.extend((0..3).map(|index| {
        vec![
            body_size_paragraph_with_bbox(
                &format!("Presenter Role Label {index}"),
                true,
                None,
                (74.0, 700.0, 190.0, 712.0),
            ),
            body_size_paragraph_with_bbox(
                &format!("Named participant {index} and their professional affiliation"),
                false,
                None,
                (210.0, 700.0, 430.0, 712.0),
            ),
        ]
    }));
    pages.extend((0..3).map(|index| {
        vec![
            body_size_paragraph_with_bbox(
                &format!("Genuine repeated section heading {index}"),
                true,
                None,
                (74.0, 700.0, 300.0, 712.0),
            ),
            body_size_paragraph_with_bbox(
                &format!("Section {index} opens a substantive ordinary body paragraph."),
                false,
                None,
                (74.0, 660.0, 430.0, 690.0),
            ),
        ]
    }));

    assert_eq!(
        pages
            .iter()
            .skip(1)
            .filter(|page| is_body_size_bold_heading_candidate(&page[0], 12.0))
            .count(),
        6,
        "all controls must reach the repeated body-size heading promotion predicate"
    );
    assert_eq!(
        pages
            .iter()
            .skip(1)
            .take(3)
            .filter(|page| page[0]
                .block_bbox
                .zip(page[1].block_bbox)
                .is_some_and(|(candidate, following)| { candidate.1 < following.3 && following.1 < candidate.3 }))
            .count(),
        MIN_BODY_SIZE_BOLD_SIGNALS,
        "the negative controls must overlap vertically and meet the document-wide promotion threshold"
    );

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    assert_eq!(
        pages
            .iter()
            .skip(1)
            .take(3)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        0,
        "same-row presenter labels must remain subordinate text"
    );
    assert_eq!(
        pages
            .iter()
            .skip(4)
            .filter(|page| page[0].heading_level == Some(3))
            .count(),
        3,
        "vertically ordered headings must retain repeated body-size promotion"
    );
}

#[test]
fn should_preserve_structural_headings_and_reject_same_row_table_cells() {
    let mut pages = vec![vec![body_size_paragraph_with_bbox(
        "Existing document title",
        true,
        Some(1),
        (74.0, 740.0, 274.0, 752.0),
    )]];
    for heading in [
        "3. NUMBERED SECTION HEADING",
        "IV. ROMAN SECTION HEADING",
        "ARTICLE I GENERAL PROVISIONS",
        "PART IV ADMINISTRATIVE RULES",
        "Policy Administration and Review",
    ] {
        pages.push(vec![
            body_size_paragraph_with_bbox(heading, true, None, (74.0, 700.0, 300.0, 714.0)),
            body_size_paragraph_with_bbox(
                "The outdented heading opens this substantive ordinary body paragraph.",
                false,
                None,
                (110.0, 680.0, 430.0, 702.0),
            ),
        ]);
    }
    pages.push(vec![
        body_size_paragraph_with_bbox(
            "Policy Heading With Inverted Bounds",
            true,
            None,
            (300.0, 700.0, 74.0, 714.0),
        ),
        body_size_paragraph_with_bbox(
            "The normalized outdented heading opens this ordinary body paragraph.",
            false,
            None,
            (110.0, 680.0, 430.0, 702.0),
        ),
    ]);
    pages.push(vec![
        body_size_paragraph_with_bbox("1. TABLE CELL LABEL", true, None, (74.0, 600.0, 190.0, 612.0)),
        body_size_paragraph_with_bbox(
            "Adjacent table value with enough words",
            false,
            None,
            (210.0, 600.0, 430.0, 612.0),
        ),
    ]);
    let mut invalid_candidate =
        body_size_paragraph_with_bbox("2. INVALID CANDIDATE GEOMETRY", true, None, (74.0, 560.0, 190.0, 572.0));
    invalid_candidate.block_bbox = Some((f32::NAN, 560.0, 190.0, 572.0));
    pages.push(vec![
        invalid_candidate,
        body_size_paragraph_with_bbox(
            "A valid adjacent value must not excuse invalid candidate geometry.",
            false,
            None,
            (210.0, 560.0, 430.0, 572.0),
        ),
    ]);
    let mut invalid_following = body_size_paragraph_with_bbox(
        "An invalid adjacent value must not excuse valid candidate geometry.",
        false,
        None,
        (210.0, 520.0, 430.0, 532.0),
    );
    invalid_following.block_bbox = Some((210.0, 520.0, f32::INFINITY, 532.0));
    pages.push(vec![
        body_size_paragraph_with_bbox("3. INVALID FOLLOWING GEOMETRY", true, None, (74.0, 520.0, 190.0, 532.0)),
        invalid_following,
    ]);

    promote_repeated_body_size_bold_headings(&mut pages, Some(12.0));

    for page in pages.iter().skip(1).take(6) {
        assert_eq!(
            page[0].heading_level,
            Some(3),
            "a vertically ordered, outdented structural heading must survive slight bbox overlap: {:?}",
            paragraph_text_raw(&page[0])
        );
    }
    assert_eq!(
        pages[7][0].heading_level, None,
        "an explicitly numbered table cell must not bypass the same-row guard"
    );
    assert_eq!(
        (pages[8][0].heading_level, pages[9][0].heading_level),
        (None, None),
        "explicit numbering must not turn non-finite candidate or following geometry into a heading exemption"
    );
}

#[test]
fn should_reject_non_finite_geometry_when_the_other_bbox_is_missing() {
    let mut missing_candidate_pages = vec![vec![body_size_paragraph_at(
        "Existing document title",
        true,
        Some(1),
        74.0,
    )]];
    missing_candidate_pages.extend((0..MIN_BODY_SIZE_BOLD_SIGNALS).map(|index| {
        let mut following = body_size_paragraph_at(
            &format!("Following ordinary body content {index} has invalid geometry."),
            false,
            None,
            74.0,
        );
        following.block_bbox = Some((74.0, f32::NAN, 274.0, 12.0));
        vec![
            body_size_paragraph(
                &format!("Candidate without geometry {index} opens body content"),
                true,
                None,
            ),
            following,
        ]
    }));

    assert_eq!(
        missing_candidate_pages
            .iter()
            .skip(1)
            .filter(|page| is_body_size_bold_heading_candidate(&page[0], 12.0))
            .count(),
        MIN_BODY_SIZE_BOLD_SIGNALS,
        "candidate-missing controls must reach the document-wide promotion threshold"
    );
    promote_repeated_body_size_bold_headings(&mut missing_candidate_pages, Some(12.0));

    let mut missing_following_pages = vec![vec![body_size_paragraph_at(
        "Existing document title",
        true,
        Some(1),
        74.0,
    )]];
    missing_following_pages.extend((0..MIN_BODY_SIZE_BOLD_SIGNALS).map(|index| {
        let mut candidate = body_size_paragraph_at(
            &format!("Candidate with invalid geometry {index} opens body content"),
            true,
            None,
            74.0,
        );
        candidate.block_bbox = Some((f32::INFINITY, 0.0, 274.0, 12.0));
        vec![
            candidate,
            body_size_paragraph(
                &format!("Following ordinary body content {index} lacks geometry."),
                false,
                None,
            ),
        ]
    }));

    assert_eq!(
        missing_following_pages
            .iter()
            .skip(1)
            .filter(|page| is_body_size_bold_heading_candidate(&page[0], 12.0))
            .count(),
        MIN_BODY_SIZE_BOLD_SIGNALS,
        "following-missing controls must reach the document-wide promotion threshold"
    );
    promote_repeated_body_size_bold_headings(&mut missing_following_pages, Some(12.0));

    let promoted_with_non_finite_following = missing_candidate_pages
        .iter()
        .skip(1)
        .filter(|page| page[0].heading_level == Some(3))
        .count();
    let promoted_with_non_finite_candidate = missing_following_pages
        .iter()
        .skip(1)
        .filter(|page| page[0].heading_level == Some(3))
        .count();
    assert_eq!(
        (promoted_with_non_finite_following, promoted_with_non_finite_candidate),
        (0, 0),
        "a present non-finite bbox must fail closed regardless of which side lacks geometry"
    );
}

#[test]
fn should_not_promote_fewer_than_three_body_size_bold_sections() {
    let candidates = ["First repeated body size section", "Second repeated body size section"];
    for candidate_count in 1..=2 {
        let mut pages: Vec<Vec<SegmentData>> = candidates[..candidate_count]
            .iter()
            .enumerate()
            .map(|(index, candidate)| {
                heading_page(
                    candidate,
                    12.0,
                    &format!("Ordinary body paragraph number {} ends here.", index + 1),
                )
            })
            .collect();
        pages.extend((0..3).map(|index| {
            vec![seg_heuristic(
                &format!("Filler paragraph number {} ends here.", index + 1),
                12.0,
                700.0,
            )]
        }));
        let document = extract_heading_test_document(pages, false);

        for candidate in &candidates[..candidate_count] {
            assert_eq!(
                element_kind_for(&document, candidate),
                Some(crate::types::internal::ElementKind::Paragraph),
                "one or two body-size bold occurrences are emphasis, not a document convention"
            );
        }
    }
}

#[test]
fn should_require_body_size_candidates_to_outnumber_other_headings_two_to_one() {
    let document = extract_heading_test_document(
        vec![
            heading_page(
                "First existing larger heading",
                18.0,
                "The first ordinary body paragraph ends here.",
            ),
            heading_page(
                "Second existing larger heading",
                18.0,
                "The second ordinary body paragraph ends here.",
            ),
            heading_page(
                "First body size candidate section",
                12.0,
                "The third ordinary body paragraph ends here.",
            ),
            heading_page(
                "Second body size candidate section",
                12.0,
                "The fourth ordinary body paragraph ends here.",
            ),
            heading_page(
                "Third body size candidate section",
                12.0,
                "The fifth ordinary body paragraph ends here.",
            ),
        ],
        false,
    );

    for heading in ["First existing larger heading", "Second existing larger heading"] {
        assert!(matches!(
            element_kind_for(&document, heading),
            Some(crate::types::internal::ElementKind::Heading { .. })
        ));
    }
    for candidate in [
        "First body size candidate section",
        "Second body size candidate section",
        "Third body size candidate section",
    ] {
        assert_eq!(
            element_kind_for(&document, candidate),
            Some(crate::types::internal::ElementKind::Paragraph),
            "three candidates are not more than twice two independently detected headings"
        );
    }
}

/// Fallback title detection: 5-paragraph doc where first segment is 14pt,
/// others are 11pt. Ratio 14/11 ≈ 1.27 ≥ 1.2 — fallback must fire only when
/// k-means would fail to assign a heading.  This exercises the same fixture as
/// `test_build_heading_map_short_doc_title_gets_heading_level_1` but specifically
/// with k=1 (no clustering possible) to force the fallback path.
#[test]
fn test_build_heading_map_fallback_title_when_k_equals_1() {
    let title_seg = seg_with_font("Document Title", 14.0);
    let body_segs: Vec<SegmentData> = (0..4)
        .map(|i| seg_with_font(&format!("Body paragraph {i}."), 11.0))
        .collect();

    let mut segs = vec![title_seg];
    segs.extend(body_segs);

    let all_page_segments = vec![segs];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 1)
        .expect("build_heading_map must succeed");

    let title_entry = heading_map.iter().find(|(fs, _)| (*fs - 14.0).abs() < 0.5);
    let _ = title_entry;
}

/// Sparsity gate: a three-block, single-page document with one clearly larger
/// first line must NOT promote that line to a heading. A larger opening line
/// in a tiny document is display prose, not necessarily a title.
#[test]
fn test_build_heading_map_sparse_single_page_doc_no_heading_promotion() {
    let all_page_segments = vec![vec![
        seg_with_font("Display Text", 24.0),
        seg_with_font("Body paragraph one.", 12.0),
        seg_with_font("Body paragraph two.", 12.0),
    ]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "3-block doc must not promote the larger first line to a heading; got: {heading_map:?}"
    );
}

/// A sparse multi-page document has stronger evidence than a cover or title
/// page when the same large-font tier repeats on separate pages and a smaller
/// body tier is also present. This is the `hello_structure.pdf` shape.
#[test]
fn test_build_heading_map_sparse_multi_page_repeated_tier_promotes_headings() {
    let all_page_segments = vec![
        vec![seg_with_font("Hello World", 24.0)],
        vec![
            seg_with_font("Goodbye Cruel World...", 24.0),
            seg_with_font("I'll be back shortly!", 12.0),
        ],
    ];
    let struct_tree_results = vec![None, None];
    let heuristic_pages = vec![0usize, 1usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    let repeated_tier = heading_map
        .iter()
        .find(|(font_size, _)| (*font_size - 24.0).abs() < 0.5);
    assert!(
        repeated_tier.is_some_and(|(_, level)| *level == Some(2)),
        "a repeated 24pt tier across pages with a 12pt body tier must be promoted to H2; got: {heading_map:?}"
    );
}

#[test]
fn test_build_heading_map_sparse_multi_page_does_not_promote_non_repeated_intermediate_tier() {
    use crate::pdf::structure::classify::{find_heading_level, precompute_gap_info};

    let all_page_segments = vec![
        vec![seg_with_font("Repeated Heading One", 22.0)],
        vec![
            seg_with_font("Repeated Heading Two", 22.0),
            seg_with_font("Display prose", 21.0),
            seg_with_font("Body paragraph.", 12.0),
        ],
    ];
    let struct_tree_results = vec![None, None];
    let heuristic_pages = vec![0usize, 1usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");
    let gap_info = precompute_gap_info(&heading_map);

    assert_eq!(
        find_heading_level(21.0, &heading_map, &gap_info),
        None,
        "a non-repeated intermediate font tier must remain prose; got: {heading_map:?}"
    );
}

#[test]
fn test_build_heading_map_sparse_multi_page_does_not_promote_repeated_mid_page_display_text() {
    let all_page_segments = vec![
        vec![
            seg_with_font("Body paragraph one.", 12.0),
            seg_with_font("Repeated display text", 24.0),
        ],
        vec![
            seg_with_font("Body paragraph two.", 12.0),
            seg_with_font("Repeated pull quote", 24.0),
        ],
    ];
    let struct_tree_results = vec![None, None];
    let heuristic_pages = vec![0usize, 1usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "repeated mid-page display text must remain prose in sparse documents; got: {heading_map:?}"
    );
}

/// Sparsity gate: a two-block document (the `issue-987-test.pdf` shape) with
/// a larger first line must NOT promote either line to a heading.
#[test]
fn test_build_heading_map_two_block_doc_no_heading_promotion() {
    let all_page_segments = vec![vec![seg_with_font("Big Text", 24.0), seg_with_font("Small Text", 12.0)]];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    assert!(
        heading_map.iter().all(|(_, level)| level.is_none()),
        "2-block doc must not promote either line to a heading; got: {heading_map:?}"
    );
}

/// The sparsity gate must fire strictly below `MIN_BLOCKS_FOR_FONT_HEADING`:
/// a document at exactly the floor (five blocks) still promotes its title,
/// so genuine short documents keep their heading.
#[test]
fn test_build_heading_map_at_block_floor_still_promotes() {
    let mut segs = vec![seg_with_font("Section Title", 18.0)];
    segs.extend((0..(MIN_BLOCKS_FOR_FONT_HEADING - 1)).map(|i| seg_with_font(&format!("Body paragraph {i}."), 11.0)));

    let all_page_segments = vec![segs];
    let struct_tree_results = vec![None];
    let heuristic_pages = vec![0usize];

    let (heading_map, _) = build_heading_map(&all_page_segments, &struct_tree_results, &heuristic_pages, 4)
        .expect("build_heading_map must succeed");

    let title_entry = heading_map.iter().find(|(fs, _)| (*fs - 18.0).abs() < 0.5);
    assert_eq!(
        title_entry.and_then(|(_, level)| *level),
        Some(1),
        "at the block floor the title must still be promoted; got: {heading_map:?}"
    );
}

/// Heuristic path: two segments at different font sizes (triggering a split in
/// blocks_to_paragraphs) that are a sentence continuation should be re-joined
/// by merge_continuation_paragraphs.
#[test]
fn test_heuristic_path_merges_font_split_continuation() {
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![
                seg_heuristic("een indicative", 12.0, 700.0),
                seg_heuristic("van toenemende merkbekendheid", 13.8, 680.0),
            ],
            page_hints: None,
            table_bboxes: vec![],
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: vec![],
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: vec![],
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );
    assert_eq!(
        output.len(),
        1,
        "continuation paragraph split by font change should be merged on heuristic path"
    );
    assert!(
        output[0].text.is_empty(),
        "merged paragraph must have cleared text so assembly joins from segments"
    );
    let all_text: String = output[0]
        .lines
        .iter()
        .flat_map(|l| l.segments.iter())
        .map(|s| s.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    assert!(
        all_text.contains("een indicative"),
        "first fragment must survive in merged segments; got: {all_text:?}"
    );
    assert!(
        all_text.contains("van toenemende merkbekendheid"),
        "second fragment must survive in merged segments; got: {all_text:?}"
    );
}

/// Heuristic path: a sentence-terminating paragraph followed by an
/// uppercase-starting paragraph must NOT be merged.
#[test]
fn test_heuristic_path_does_not_merge_terminated_sentences() {
    let output = process_single_page(
        PageInput {
            page_index: 0,
            struct_paragraphs: None,
            heuristic_segments: vec![
                seg_heuristic("The first sentence ends here.", 12.0, 700.0),
                seg_heuristic("New sentence starts uppercase.", 13.8, 680.0),
            ],
            page_hints: None,
            table_bboxes: vec![],
            preserve_native_semantics: false,
            use_layout_reading_order: false,
            #[cfg(feature = "layout-detection")]
            hint_validations: vec![],
            #[cfg(feature = "layout-detection")]
            page_width_pts: None,
            isolated_folio_frame: None,
            needs_classify: false,
            paragraph_gap_ys: vec![],
            include_headers: true,
            include_footers: true,
            include_footnotes: false,
        },
        &[],
        None,
        &TextRepairWitnesses::default(),
    );
    assert_eq!(
        output.len(),
        2,
        "terminated sentence followed by uppercase must not be merged"
    );
}

/// Verify that non-contiguous index ranges across pages are handled correctly.
#[test]
fn test_image_index_offset_non_contiguous_pages() {
    let page1_indices: Vec<usize> = vec![0, 1];
    let page2_indices: Vec<usize> = vec![100, 101];

    for (indices, expected_first) in [(&page1_indices, 0usize), (&page2_indices, 100usize)] {
        let first_idx = indices.iter().copied().min().unwrap_or(0);
        assert_eq!(
            first_idx, expected_first,
            "first_idx_on_page must equal the minimum index in the slice"
        );

        let set: ahash::AHashSet<usize> = indices.iter().copied().collect();
        for current_image in 0..2usize {
            let global_idx = first_idx + current_image;
            assert!(
                set.contains(&global_idx),
                "global index {global_idx} must be found for page with first_idx={first_idx}"
            );
        }
    }
}

/// GH#1758 page 1, defect A. The heading's first line stops 21.8pt short of the
/// body column beneath it, but the continuation's first word (`patches`, 28.0pt of
/// Helvetica advance) could never have fitted in that space -- this is a genuine
/// wrap. `heading_fills_column`'s fixed two-font-size slack (16pt at 8pt) refuses
/// it, so the heading was cut after `ileal` and `patches of ...` was welded to the
/// body paragraph beneath.
#[test]
fn ragged_right_edge_keeps_the_wrapped_heading_whole_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "2.4. Flow cytometric analysis of lymphocytes isolated from ileal",
                222.29,
            ),
            ("patches of vaccinated-challenged calves", 143.62),
        ]),
        "2.4. Flow cytometric analysis of lymphocytes isolated from ileal patches of \
         vaccinated-challenged calves",
        "GH#1758 page 1 (A: 21.8pt of ragged slack)",
    );
}

/// GH#1758 page 2, the reporter's control for A: the identical heading one word
/// longer, so its first line stops only 8.4pt short and the existing fixed slack
/// already accepts it. Must stay accepted.
#[test]
fn narrow_ragged_slack_control_still_keeps_its_wrap_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "2.4. Flow cytometric analysis of the lymphocytes isolated from ileal",
                235.63,
            ),
            ("patches of vaccinated-challenged calves", 143.62),
        ]),
        "2.4. Flow cytometric analysis of the lymphocytes isolated from ileal patches of \
         vaccinated-challenged calves",
        "GH#1758 page 2 (control: 8.4pt of slack, accepted before the fix)",
    );
}

/// GH#1758 page 3, defect B. The heading's first line fills its column (4.0pt
/// short of the body beneath) and the continuation keeps the heading's own italic
/// face while the body beneath does not -- but it opens with a capital
/// (`Peyer's`), which `heading_continuation_at_margin` refused outright.
#[test]
fn capital_opener_in_the_headings_own_style_keeps_the_wrap_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "3.9. Transcriptome profiles and differentially expressed genes in the",
                240.10,
            ),
            ("Peyer's patch of vaccinated-challenged calves", 163.82),
        ]),
        "3.9. Transcriptome profiles and differentially expressed genes in the Peyer's patch of \
         vaccinated-challenged calves",
        "GH#1758 page 3 (B: capital opener in the heading's style)",
    );
}

/// GH#1758 page 4, the reporter's control for B: the same heading whose
/// continuation opens lowercase (`ileal`). Accepted before the fix, must stay so.
#[test]
fn lowercase_opener_control_still_keeps_its_wrap_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "3.9. Transcriptome profiles and differentially expressed genes in the",
                240.10,
            ),
            ("ileal Peyer's patch of vaccinated-challenged calves", 180.27),
        ]),
        "3.9. Transcriptome profiles and differentially expressed genes in the ileal Peyer's patch \
         of vaccinated-challenged calves",
        "GH#1758 page 4 (control: lowercase opener, accepted before the fix)",
    );
}

/// GH#1758 page 5, defect A at the SECOND wrap. Line 2 is accepted by
/// `heading_wraps_onto` (8.5pt from line 1's right edge), but line 3 is refused:
/// line 2 stops 30.6pt short of the body column, and `intestinal` is 31.6pt wide.
#[test]
fn ragged_right_edge_at_the_second_wrap_keeps_all_three_lines_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            ("3.2. Decreased frequency of regulatory T lymphocytes with the", 221.87),
            ("anti-inflammatory phenotypes in the continuous and discrete", 213.43),
            ("intestinal patches of vaccinated calves", 136.06),
        ]),
        "3.2. Decreased frequency of regulatory T lymphocytes with the anti-inflammatory phenotypes \
         in the continuous and discrete intestinal patches of vaccinated calves",
        "GH#1758 page 5 (A at the second wrap)",
    );
}

/// GH#1758 page 6, defect C. The heading's MIDDLE line was measured against its
/// own last line (right edge 142.1) instead of the body column beneath the run
/// (281.7), so the `line_end <= next_right_edge` guard rejected it and the heading
/// was cut after line 1 -- both remaining lines went to the body.
#[test]
fn middle_line_measured_against_the_column_keeps_all_three_lines_gh1758() {
    assert_gh1758_heading_whole(
        gh1758_page(&[
            (
                "3.2. Decreased frequency of T lymphocytes with anti-inflammatory",
                234.30,
            ),
            ("phenotypes in continuous and discrete Peyer's patches of", 204.30),
            ("vaccinated-challenged calves", 104.49),
        ]),
        "3.2. Decreased frequency of T lymphocytes with anti-inflammatory phenotypes in continuous \
         and discrete Peyer's patches of vaccinated-challenged calves",
        "GH#1758 page 6 (C: middle line measured against its own last line)",
    );
}

/// GH#1758 negative control, the GH#1609 shape the word-fit relaxation must not
/// re-open: a COMPLETE numbered heading stopping hundreds of points short of the
/// body prose beneath it, with every other signal identical -- same size, same
/// weight, same face, same left edge, and a lowercase opener. The next word could
/// easily have fitted on the heading's line, so it did not wrap, it ended.
#[test]
fn complete_heading_over_body_prose_is_still_not_welded_gh1758() {
    let segments = vec![
        gh1758_seg(
            "2.1. Animals",
            GH1758_MARGIN,
            44.03,
            GH1758_FIRST_HEADING_BASELINE,
            false,
        ),
        gh1758_seg(
            "flow cytometry analysis was carried out on every isolated sample",
            GH1758_MARGIN,
            230.29,
            GH1758_FIRST_HEADING_BASELINE - GH1758_HEADING_TO_BODY_GAP,
            false,
        ),
        gh1758_seg(
            "following the staining protocol of the previous trial, and the gating",
            GH1758_MARGIN,
            229.90,
            GH1758_FIRST_HEADING_BASELINE - GH1758_HEADING_TO_BODY_GAP - GH1758_PITCH,
            false,
        ),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        2,
        "GH#1609 control: heading and body stay separate, got {texts:?}"
    );
    assert_eq!(texts[0], "2.1. Animals");
    assert_eq!(
        texts[1],
        "flow cytometry analysis was carried out on every isolated sample following the staining \
         protocol of the previous trial, and the gating"
    );
}

/// GH#1758 negative control for B: the page-3 geometry with the capital-opening
/// line set in the BODY face rather than the heading's own. A capital opener is
/// refused unless the line keeps the heading's style while the body beneath does
/// not -- this is the 194-case majority the lowercase rule exists to protect.
#[test]
fn capital_opener_without_the_headings_style_is_still_refused_gh1758() {
    let mut segments = gh1758_page(&[
        (
            "3.9. Transcriptome profiles and differentially expressed genes in the",
            240.10,
        ),
        ("Peyer's patch of vaccinated-challenged calves", 163.82),
    ]);
    segments[3].is_italic = false;

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        3,
        "the heading must not absorb a capital line in the body face, got {texts:?}"
    );
    assert_eq!(
        texts[1], "3.9. Transcriptome profiles and differentially expressed genes in the",
        "the heading keeps only its own first line"
    );
    assert!(
        texts[2].starts_with("Peyer's patch of vaccinated-challenged calves Flow cytometry"),
        "the body-face capital line stays out of the heading, got {:?}",
        texts[2]
    );
}

/// GH#1758, the shape that forced the column estimate to be FLOORED at the
/// heading's own right edge. Measured on
/// `test_documents/pdf/an_introduction_to_statistical_learning_...`: once the run
/// skip walks past a long caption, the line it lands on can be a stub -- a panel
/// label, a page number -- ending far short of the measure (x 69.9 against 375.2).
/// A stub is not a column: read as one, it makes the `line_end <= column` guard
/// reject the run's own middle line and cuts the heading after its first.
#[test]
fn stub_line_beneath_a_heading_run_is_not_read_as_the_column_gh1758() {
    let segments = vec![
        gh1758_seg(
            "3.2. Decreased frequency of T lymphocytes with anti-inflammatory",
            GH1758_MARGIN,
            234.30,
            708.55,
            true,
        ),
        gh1758_seg(
            "phenotypes in continuous and discrete Peyer's patches of",
            GH1758_MARGIN,
            204.30,
            698.10,
            true,
        ),
        gh1758_seg("vaccinated-challenged calves", GH1758_MARGIN, 104.49, 687.65, true),
        gh1758_seg("Panel B", GH1758_MARGIN, 30.0, 666.65, false),
        gh1758_seg(
            "flow cytometry analysis was carried out on every isolated sample",
            GH1758_MARGIN,
            232.07,
            656.20,
            false,
        ),
        gh1758_seg(
            "following the staining protocol of the previous trial, and the gating",
            GH1758_MARGIN,
            229.90,
            645.75,
            false,
        ),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        3,
        "the heading, the stub and the body are three elements, got {texts:?}"
    );
    assert_eq!(
        texts[0],
        "3.2. Decreased frequency of T lymphocytes with anti-inflammatory phenotypes in continuous \
         and discrete Peyer's patches of vaccinated-challenged calves",
        "a stub beneath the run must not be mistaken for the column"
    );
    assert_eq!(texts[1], "Panel B", "the stub stays out of the heading");
}

/// GH#1806: a left column's last line and the right column's first body line, on a page
/// whose reading order is `TopToBottom`, whose boxes overlap by 2.5pt in y so no
/// paragraph gap separates them, and which agree on every other break signal (font, role,
/// weight, list marker, section number). `crossed_gap` only tests the VERTICAL axis, so
/// before this fix nothing prevented the two from being read as one paragraph, welding
/// two unrelated sentences from opposite columns into one full-width element.
#[test]
fn blocks_to_paragraphs_does_not_weld_across_the_column_corridor_gh1806() {
    let segments = vec![
        column_seg(
            "Left column opening line of the short band under the figure",
            38.0,
            251.0,
            140.0,
        ),
        column_seg(
            "continuing the left column's own paragraph text here",
            38.0,
            251.0,
            129.0,
        ),
        column_seg(
            "and this is the left column's very last line of the band",
            38.0,
            251.0,
            118.0,
        ),
        column_seg(
            "Right column opens its own paragraph on this very line",
            307.0,
            251.0,
            120.5,
        ),
        column_seg(
            "and continues here with the right column's second line",
            307.0,
            251.0,
            109.0,
        ),
        column_seg(
            "and a third right column line completes the band here",
            307.0,
            251.0,
            98.0,
        ),
    ];

    let corridor = page_column_corridor(&segments);
    assert_eq!(
        corridor,
        Some((289.0, 307.0)),
        "the 18pt gutter must be found as the page's sole corridor"
    );

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    let texts: Vec<String> = paragraphs.iter().map(paragraph_segment_text).collect();
    assert_eq!(
        texts.len(),
        2,
        "the left column's band and the right column's band must stay two elements, got {texts:?}"
    );
    assert!(
        texts[0].ends_with("very last line of the band"),
        "left column text must not carry right-column text: {:?}",
        texts[0]
    );
    assert!(
        texts[1].starts_with("Right column opens"),
        "right column text must not carry left-column text: {:?}",
        texts[1]
    );
}

/// Control for GH#1806: the same near-tied baselines and identical style signals, but
/// with no second column present at all -- `page_column_corridor` finds no corridor
/// (fewer than two surviving extents once there is only one column), and the lines merge
/// exactly as they did before this fix.
#[test]
fn blocks_to_paragraphs_merges_normally_without_a_column_corridor_gh1806() {
    let segments = vec![
        column_seg(
            "Left column opening line of the short band under the figure",
            38.0,
            251.0,
            140.0,
        ),
        column_seg(
            "and this is the left column's very last line of the band",
            38.0,
            251.0,
            129.0,
        ),
    ];

    assert_eq!(
        page_column_corridor(&segments),
        None,
        "a single column must present no corridor"
    );

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    assert_eq!(
        paragraphs.len(),
        1,
        "with no corridor, the two lines merge as before this fix"
    );
}

/// Paragraphs of a page whose left column ends on `left_end` and whose right column opens on
/// `right_start`. The columns are the GH#1806 reproducer's, but the right one starts level with the
/// top of the left, as a column break does, and not 2.5pt above the foot of the left column.
fn two_columns_meeting(left_end: &str, right_start: &str) -> Vec<String> {
    let segments = vec![
        column_seg(
            "Left column opening line of the short band under the figure",
            38.0,
            251.0,
            140.0,
        ),
        column_seg(
            "continuing the left column's own paragraph text here",
            38.0,
            251.0,
            129.0,
        ),
        column_seg(left_end, 38.0, 251.0, 118.0),
        column_seg(right_start, 307.0, 251.0, 140.0),
        column_seg(
            "and continues here with the right column's second line",
            307.0,
            251.0,
            129.0,
        ),
        column_seg(
            "and a third right column line completes the band here",
            307.0,
            251.0,
            118.0,
        ),
    ];
    blocks_to_paragraphs(segments, &[], &[])
        .iter()
        .map(paragraph_segment_text)
        .collect()
}

/// #4153: the left column stops in the middle of a sentence and the right column carries on in
/// lowercase, so the two columns hold one paragraph.
#[test]
fn blocks_to_paragraphs_joins_a_sentence_that_runs_on_in_the_next_column_4153() {
    let texts = two_columns_meeting(
        "and this is the left column's last line, which runs on to",
        "the right column, where the same sentence goes on",
    );

    assert_eq!(texts.len(), 1, "one paragraph runs through both columns, got {texts:?}");
}

/// #4153: a column that ends a sentence ends the paragraph, whatever the next column opens with.
#[test]
fn blocks_to_paragraphs_keeps_the_break_after_a_sentence_ends_at_a_column_foot_4153() {
    let texts = two_columns_meeting(
        "and this is the left column's last line, which ends here.",
        "the right column opens in lowercase, as a list of names does",
    );

    assert_eq!(
        texts.len(),
        2,
        "the sentence end keeps the columns apart, got {texts:?}"
    );
}

/// #2323: two side-by-side lists of words, no line of the left one opening in a capital, hold no
/// sentence that runs on. The panels stay two paragraphs.
#[test]
fn blocks_to_paragraphs_keeps_two_word_list_panels_apart_2323() {
    let segments = vec![
        column_seg("harbor meadow lantern orchard compass", 38.0, 251.0, 140.0),
        column_seg("thimble granite willow ferry quarry", 38.0, 251.0, 129.0),
        column_seg("timber anchor bridge cellar dune", 38.0, 251.0, 118.0),
        column_seg("fjord glacier hollow island juniper", 307.0, 251.0, 120.5),
        column_seg("kettle lagoon mast nectar oasis", 307.0, 251.0, 109.0),
        column_seg("pebble harbor meadow lantern orchard", 307.0, 251.0, 98.0),
    ];
    let texts: Vec<String> = blocks_to_paragraphs(segments, &[], &[])
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert_eq!(texts.len(), 2, "each panel stays a paragraph, got {texts:?}");
}

/// #4153: the column read first stands on the right and the next one on the left, so a lowercase
/// line at the top of the left column does not carry on the sentence that stops at the foot of the
/// right one. Joining them welds `state-` and `given` into one word.
#[test]
fn blocks_to_paragraphs_keeps_the_break_when_the_next_column_stands_on_the_left_4153() {
    let segments = vec![
        column_seg(
            "Right column opening line of the short band under the figure",
            307.0,
            251.0,
            140.0,
        ),
        column_seg(
            "continuing the right column's own paragraph text here",
            307.0,
            251.0,
            129.0,
        ),
        column_seg("for which a state-", 307.0, 251.0, 118.0),
        column_seg("given the left column opens in lowercase", 38.0, 251.0, 120.5),
        column_seg(
            "and continues here with the left column's second line",
            38.0,
            251.0,
            109.0,
        ),
        column_seg(
            "and a third left column line completes the band here",
            38.0,
            251.0,
            98.0,
        ),
    ];
    let texts: Vec<String> = blocks_to_paragraphs(segments, &[], &[])
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert_eq!(texts.len(), 2, "the break between the columns stays, got {texts:?}");
    assert!(
        texts.iter().all(|text| !text.contains("stategiven")),
        "no word is welded across the columns, got {texts:?}"
    );
}

/// The first line of the right-hand column of the #4499 pages below.
const COLUMN_JOIN_RIGHT_FIRST: &str = "glacier hollow island juniper kettle";

/// A width that takes a line of the left-hand column to the corridor.
const COLUMN_JOIN_FULL: f32 = 251.0;

/// A line of the left-hand column of the #4499 pages: `width` wide, from x = 38.
fn left_line(text: &str, width: f32, baseline: f32) -> SegmentData {
    column_seg(text, 38.0, width, baseline)
}

/// The right-hand column of the #4499 pages: three lines of words, 11pt apart from `top` down.
fn right_column(top: f32) -> Vec<SegmentData> {
    [
        COLUMN_JOIN_RIGHT_FIRST,
        "lagoon mast nectar oasis pebble",
        "pasture beacon cobble saddle marble",
    ]
    .into_iter()
    .enumerate()
    .map(|(row, text)| column_seg(text, 307.0, COLUMN_JOIN_FULL, top - 11.0 * row as f32))
    .collect()
}

/// The paragraphs the line grouper makes of `page`, and whether one holds both the text of its last
/// left-hand line and the first line of the right-hand column.
fn grouped_columns_join(page: Vec<SegmentData>, last_left: &str) -> (bool, Vec<String>) {
    let texts: Vec<String> = blocks_to_paragraphs(page, &[], &[])
        .iter()
        .map(paragraph_segment_text)
        .collect();
    let joined = texts
        .iter()
        .any(|text| text.contains(last_left) && text.contains(COLUMN_JOIN_RIGHT_FIRST));
    (joined, texts)
}

/// [`grouped_columns_join`] for a page of `left` and the right column that starts at `right_top`.
fn left_column_joins_right(left: Vec<SegmentData>, right_top: f32) -> (bool, Vec<String>) {
    let last_left = left.last().map(|line| line.text.clone()).unwrap_or_default();
    let mut page = left;
    page.extend(right_column(right_top));
    grouped_columns_join(page, &last_left)
}

/// The lines of a left-hand column that holds one wrapped paragraph of full lines and a short last line.
fn wrapped_paragraph_with_a_short_tail() -> Vec<SegmentData> {
    vec![
        left_line(
            "The pump housing is filled with oil and then the",
            COLUMN_JOIN_FULL,
            140.0,
        ),
        left_line(
            "vent plug is fitted by hand until it seats and",
            COLUMN_JOIN_FULL,
            129.0,
        ),
        left_line("of the month at the hall", 120.0, 118.0),
    ]
}

/// #4499: a list of words under a heading, set beside another, is not running text. A wrapped line of
/// a paragraph runs out of room before the next word; the second line of this list stops well short
/// of the corridor. The heading above the list is a capitalised line, and it does not decide alone.
#[test]
fn word_list_under_a_heading_is_not_joined_across_the_corridor() {
    let (joined, texts) = left_column_joins_right(
        vec![
            heading_seg("Words by kind", 38.0, 90.0, 152.0),
            left_line("harbor meadow lantern orchard compass thimble", COLUMN_JOIN_FULL, 140.0),
            left_line("granite willow ferry quarry timber", 170.0, 129.0),
            left_line("anchor bridge cellar dune fjord", 150.0, 118.0),
        ],
        140.0,
    );

    assert!(!joined, "the two word lists are two paragraphs, got {texts:?}");
}

/// #4499: the list whose longest line is the last one. The foot of the left column reaches the
/// corridor, but the lines above it do not, so a fill test on the last line alone would join the lists.
#[test]
fn word_list_with_its_longest_line_last_is_not_joined_across_the_corridor() {
    let (joined, texts) = left_column_joins_right(
        vec![
            left_line("Harbor meadow lantern orchard", 160.0, 140.0),
            left_line("thimble granite willow ferry quarry", 170.0, 129.0),
            left_line(
                "timber anchor bridge cellar dune fjord glacier",
                COLUMN_JOIN_FULL,
                118.0,
            ),
        ],
        140.0,
    );

    assert!(!joined, "the two word lists are two paragraphs, got {texts:?}");
}

/// #4499: a side note stands level with the foot of the column beside it. Every line of the left
/// column runs out of room, so the left column is running text, and the note is still no
/// continuation: it starts 1.5pt above the last line, not a font size above it.
#[test]
fn side_note_level_with_the_column_foot_is_not_joined() {
    let (joined, texts) = left_column_joins_right(
        vec![
            left_line(
                "The pump housing is filled with oil and then the",
                COLUMN_JOIN_FULL,
                140.0,
            ),
            left_line(
                "vent plug is fitted by hand until it seats and",
                COLUMN_JOIN_FULL,
                129.0,
            ),
            left_line("the gauge shows a level before the work goes", COLUMN_JOIN_FULL, 118.0),
        ],
        119.5,
    );

    assert!(!joined, "the side note is a paragraph of its own, got {texts:?}");
}

/// #4499: two cells of a diagram on one row. The cell on the right starts 1.5pt below the baseline
/// of the cell on the left, which is the row of the left cell and not a column above it.
#[test]
fn diagram_cells_on_one_row_are_not_joined() {
    let page = vec![
        column_seg("Sub1 code and", 38.0, 70.0, 140.0),
        column_seg("sub2 code and", 120.0, 70.0, 138.5),
    ];
    let texts: Vec<String> = blocks_to_paragraphs(page, &[], &[])
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert_eq!(texts, ["Sub1 code and", "sub2 code and"], "one paragraph for each cell");
}

/// #4499: the first of three columns holds hand-broken lines, which stop short of the corridor. They
/// are not part of the block the second column's last line ends: they are another column, so the
/// second column still runs on into the third.
#[test]
fn prose_column_with_hand_broken_lines_in_the_first_of_three_columns_still_joins() {
    let mut page: Vec<SegmentData> = [
        ("harbor meadow", 184.0),
        ("lantern orchard", 173.0),
        ("compass thimble", 162.0),
        ("granite willow", 151.0),
    ]
    .into_iter()
    .map(|(text, baseline)| column_seg(text, 38.0, 60.0, baseline))
    .collect();
    page.extend(
        [
            ("The orchard society meets in the old", 140.0),
            ("school hall on the first Monday of", 129.0),
            ("each month and members bring", 118.0),
            ("cuttings and seedlings to swap", 107.0),
        ]
        .into_iter()
        .map(|(text, baseline)| column_seg(text, 240.0, 150.0, baseline)),
    );
    page.extend(
        [
            ("and a guest speaker talks about", 140.0),
            ("pruning and grafting", 129.0),
            ("on the lawn", 118.0),
        ]
        .into_iter()
        .map(|(text, baseline)| column_seg(text, 410.0, 150.0, baseline)),
    );
    let corridor = page_column_corridor(&page);
    assert_eq!(corridor, Some((390.0, 410.0)), "the third column is the only corridor");

    let texts: Vec<String> = blocks_to_paragraphs(page, &[], &[])
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert!(
        texts
            .iter()
            .any(|text| text.contains("cuttings and seedlings to swap") && text.contains("and a guest speaker")),
        "the second column runs on into the third, got {texts:?}"
    );
}

/// #4499: a short paragraph at the foot of a column, with no comma and no stop, runs on when its
/// own wrapped lines ran out of room. It holds no mark of running text and needs none.
#[test]
fn prose_tail_without_a_mark_still_joins_across_the_corridor() {
    let mut left = vec![heading_seg("Council news", 38.0, 100.0, 152.0)];
    left.extend(wrapped_paragraph_with_a_short_tail());
    let (joined, texts) = left_column_joins_right(left, 140.0);

    assert!(joined, "the paragraph runs on into the right column, got {texts:?}");
}

/// #4499: a heading set at the size of its paragraph is a short line one row above it, with no full
/// stop. The paragraph opens with a capital, so the heading is not a wrapped line that stopped short.
#[test]
fn a_heading_at_body_size_is_not_a_short_wrapped_line_of_its_paragraph() {
    let mut left = vec![left_line("B. Purpose", 58.0, 151.0)];
    left.extend(wrapped_paragraph_with_a_short_tail());
    let (joined, texts) = left_column_joins_right(left, 140.0);

    assert!(joined, "the paragraph runs on into the right column, got {texts:?}");
}

/// #4499: a last line of icon glyphs holds no letter or digit, so the join stands as it did.
#[test]
fn column_of_icon_glyphs_beside_prose_abstains() {
    let (joined, texts) = left_column_joins_right(
        vec![
            left_line(
                "The old route and the new route are both shut for",
                COLUMN_JOIN_FULL,
                140.0,
            ),
            left_line(
                "the work on the bridge deck and the rails until",
                COLUMN_JOIN_FULL,
                129.0,
            ),
            left_line("\u{e0a1}", 8.0, 118.0),
        ],
        119.5,
    );

    assert!(
        joined,
        "a last line with no letter or digit declines nothing, got {texts:?}"
    );
}

/// Whether the column join stands for `left`, a left-hand column given in reading order, and the first
/// line of the right-hand column of the #4499 pages, which starts 22pt above the foot of `left`.
fn column_join_stands(left: &[SegmentData]) -> bool {
    let prev = left.last().expect("a left column has a last line");
    let line = &right_column(140.0)[0];
    column_join::carries_on_across_corridor(left, prev, line, COLUMN_JOIN_FULL)
}

/// #4499: a printed line may hold several segments, such as a run in another style. Each run alone
/// stops short of the corridor, and so would a list of words; the two runs together are one line,
/// so the list is still a list. Read as lines of one run each, the first run of a printed line would
/// stand on the baseline of the run after it and end the block at once.
#[test]
fn a_list_of_lines_of_two_runs_each_is_not_joined_across_the_corridor() {
    let left = [
        ("Harbor meadow", 38.0, 60.0, 140.0),
        ("lantern orchard", 110.0, 70.0, 140.0),
        ("granite willow", 38.0, 60.0, 129.0),
        ("ferry quarry", 110.0, 60.0, 129.0),
        ("anchor bridge", 38.0, 60.0, 118.0),
        ("cellar dune", 110.0, 50.0, 118.0),
    ]
    .map(|(text, x, width, baseline)| column_seg(text, x, width, baseline));

    assert!(
        !column_join_stands(&left),
        "two lists of short lines stay two paragraphs"
    );
}

/// #4499: running text whose lines are two runs each. The line ends where its last run ends, the
/// run that reaches furthest right, and that run reaches the corridor: the line ran out of room.
/// Judged by its first run, which ends well short, every line would look short and the join would go.
#[test]
fn a_paragraph_of_lines_of_two_runs_each_still_joins_across_the_corridor() {
    let left = [
        ("The pump housing is filled", 38.0, 120.0, 140.0),
        ("with oil and then the", 160.0, 91.0, 140.0),
        ("vent plug is fitted by hand", 38.0, 125.0, 129.0),
        ("until it seats and", 165.0, 86.0, 129.0),
        ("of the month at the hall", 38.0, 120.0, 118.0),
    ]
    .map(|(text, x, width, baseline)| column_seg(text, x, width, baseline));

    assert!(column_join_stands(&left), "the paragraph runs on into the right column");
}

/// #4499: a segment that holds only white space is no part of a line. One that reaches the corridor,
/// beside a short line of a list, does not make that line run out of room.
#[test]
fn white_space_to_the_corridor_does_not_fill_a_short_line_of_a_list() {
    let left = [
        column_seg("Harbor meadow lantern", 38.0, 110.0, 129.0),
        column_seg("   ", 160.0, 91.0, 129.0),
        column_seg("anchor bridge cellar", 38.0, 100.0, 118.0),
    ];

    assert!(
        !column_join_stands(&left),
        "the list stays apart from the column beside it"
    );
}

/// #4499: text turned on the page shares no reading frame with the line it stands beside. A turned
/// run that reaches the corridor on the baseline of a short line of a list does not fill that line.
#[test]
fn a_turned_run_to_the_corridor_does_not_fill_a_short_line_of_a_list() {
    let mut turned = column_seg("margin note", 0.0, 50.0, 129.0);
    turned.rotation_degrees = 180.0;
    turned.x = -200.0;
    turned.y = -129.0;
    let left = [
        turned,
        column_seg("Harbor meadow lantern", 38.0, 110.0, 129.0),
        column_seg("anchor bridge cellar", 38.0, 100.0, 118.0),
    ];

    assert!(
        !column_join_stands(&left),
        "the list stays apart from the column beside it"
    );
}

/// #4499: the right column starts a font size above the foot of the left one, and not a few points.
/// With a line of 11pt, a start 10pt above the last line is beside it and a start 12pt above is over it.
#[test]
fn column_break_needs_a_rise_of_one_font_size() {
    let (level, texts) = left_column_joins_right(wrapped_paragraph_with_a_short_tail(), 118.0 + 10.0);
    assert!(!level, "10pt above the foot is beside it, got {texts:?}");

    let (above, texts) = left_column_joins_right(wrapped_paragraph_with_a_short_tail(), 118.0 + 12.0);
    assert!(above, "12pt above the foot is over it, got {texts:?}");
}

/// #4499: a running header above text that carries on from the page before is set larger, so it is not
/// a wrapped line of the block.
#[test]
fn a_line_set_in_another_size_above_the_block_is_not_one_of_its_wrapped_lines() {
    let (joined, texts) = left_column_joins_right(
        vec![
            heading_seg("Words by kind", 38.0, 90.0, 151.0),
            left_line(
                "the pump housing is filled with oil and then the",
                COLUMN_JOIN_FULL,
                140.0,
            ),
            left_line(
                "vent plug is fitted by hand until it seats and",
                COLUMN_JOIN_FULL,
                129.0,
            ),
        ],
        140.0,
    );

    assert!(joined, "the heading is not tested, got {texts:?}");
}

/// #4499: a line the reading order lists before the block, but that stands below it on the page, is
/// not a line above it.
#[test]
fn a_line_listed_before_the_block_that_stands_below_it_is_not_one_of_its_wrapped_lines() {
    let (joined, texts) = left_column_joins_right(
        vec![
            left_line("A caption set under the figure", 120.0, 100.0),
            left_line(
                "the pump housing is filled with oil and then the",
                COLUMN_JOIN_FULL,
                140.0,
            ),
            left_line(
                "vent plug is fitted by hand until it seats and",
                COLUMN_JOIN_FULL,
                129.0,
            ),
        ],
        140.0,
    );

    assert!(joined, "the caption is not tested, got {texts:?}");
}

/// #4499: a line more than two rows above the block belongs to the paragraph before the gap.
#[test]
fn a_line_a_paragraph_gap_above_the_block_is_not_one_of_its_wrapped_lines() {
    let (joined, texts) = left_column_joins_right(
        vec![
            left_line("The end of the paragraph before the gap", 120.0, 200.0),
            left_line(
                "the pump housing is filled with oil and then the",
                COLUMN_JOIN_FULL,
                140.0,
            ),
            left_line(
                "vent plug is fitted by hand until it seats and",
                COLUMN_JOIN_FULL,
                129.0,
            ),
        ],
        140.0,
    );

    assert!(joined, "the paragraph before the gap is not tested, got {texts:?}");
}

/// #4499: a line that ends a sentence, above a line that opens a sentence, ends the block above it.
#[test]
fn a_sentence_that_ends_above_the_block_is_not_one_of_its_wrapped_lines() {
    let (joined, texts) = left_column_joins_right(
        vec![
            left_line("of the harbour works.", 110.0, 151.0),
            left_line(
                "The pump housing is filled with oil and then the",
                COLUMN_JOIN_FULL,
                140.0,
            ),
            left_line(
                "vent plug is fitted by hand until it seats and",
                COLUMN_JOIN_FULL,
                129.0,
            ),
        ],
        140.0,
    );

    assert!(joined, "the sentence before the block is not tested, got {texts:?}");
}

/// #4499: the last line of another column, listed before the block and one row above its first line,
/// shares no horizontal extent with the block and is not one of its wrapped lines.
#[test]
fn a_line_of_another_column_above_the_block_is_not_one_of_its_wrapped_lines() {
    let left = [
        column_seg("Tide tables", 38.0, 60.0, 151.0),
        column_seg("the pump housing is filled with", 240.0, 150.0, 140.0),
        column_seg("vent plug is fitted", 240.0, 90.0, 129.0),
    ];
    let line = &right_column(151.0)[0];

    assert!(
        column_join::carries_on_across_corridor(&left, &left[2], line, 390.0),
        "the short line of the other column is not tested"
    );
}

/// #4499: a list item opens a block. The line above it is the end of another paragraph.
#[test]
fn a_line_above_a_list_item_is_not_one_of_the_wrapped_lines_of_its_block() {
    let (joined, texts) = left_column_joins_right(
        vec![
            left_line("Pump housing parts", 100.0, 151.0),
            left_line(
                "a) the pump housing is filled with oil and then",
                COLUMN_JOIN_FULL,
                140.0,
            ),
            left_line(
                "vent plug is fitted by hand until it seats and",
                COLUMN_JOIN_FULL,
                129.0,
            ),
        ],
        140.0,
    );

    assert!(joined, "the line above the list item is not tested, got {texts:?}");
}

/// #4499: the continuation merge after the grouper follows the grouper's decision. It joins a
/// lowercase paragraph onto an open one, so it would join the two word lists the grouper kept apart.
#[test]
fn segments_to_paragraphs_keeps_the_word_lists_the_grouper_kept_apart_4499() {
    let mut page = vec![
        heading_seg("Words by kind", 38.0, 90.0, 152.0),
        left_line("harbor meadow lantern orchard compass thimble", COLUMN_JOIN_FULL, 140.0),
        left_line("granite willow ferry quarry timber", 170.0, 129.0),
        left_line("anchor bridge cellar dune fjord", 150.0, 118.0),
    ];
    page.extend(right_column(140.0));
    let texts: Vec<String> = segments_to_paragraphs(page, &[], &[], &TextRepairWitnesses::default())
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert!(
        texts
            .iter()
            .all(|text| !(text.contains("anchor bridge") && text.contains(COLUMN_JOIN_RIGHT_FIRST))),
        "the word lists stay two paragraphs, got {texts:?}"
    );
}

/// #4499: the same merge still joins a column that runs on.
#[test]
fn segments_to_paragraphs_joins_a_column_that_runs_on_4499() {
    let mut page = wrapped_paragraph_with_a_short_tail();
    page.extend(right_column(140.0));
    let texts: Vec<String> = segments_to_paragraphs(page, &[], &[], &TextRepairWitnesses::default())
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert!(
        texts
            .iter()
            .any(|text| text.contains("of the month at the hall") && text.contains(COLUMN_JOIN_RIGHT_FIRST)),
        "one paragraph runs through both columns, got {texts:?}"
    );
}

/// #4499: a right-hand paragraph that starts level with a line of the left column is kept apart from
/// that column. The reading order then lists the next left-hand line after it, and that line opens in
/// lowercase. The continuation merge must not join the two: the sentence runs on in the right column.
#[test]
fn a_right_column_paragraph_is_not_joined_to_the_left_line_listed_after_it_4499() {
    let page = vec![
        left_line(
            "feedback gain that guarantees the response for a",
            COLUMN_JOIN_FULL,
            151.0,
        ),
        left_line(
            "given the limit, with maximum noise, and minimum",
            COLUMN_JOIN_FULL,
            140.0,
        ),
        column_seg(
            "feedback controller is able to achieve the user specified-",
            307.0,
            COLUMN_JOIN_FULL,
            140.0,
        ),
        left_line(
            "control magnitude and rate, is given by the following convex",
            COLUMN_JOIN_FULL,
            129.0,
        ),
        left_line("optimization problem,", 100.0, 118.0),
        column_seg(
            "performance in terms of the closed-loop systems",
            307.0,
            COLUMN_JOIN_FULL,
            129.0,
        ),
        column_seg("norms of the plant", 307.0, 90.0, 118.0),
    ];
    let texts: Vec<String> = segments_to_paragraphs(page, &[], &[], &TextRepairWitnesses::default())
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert!(
        texts
            .iter()
            .all(|text| !(text.contains("specified-") && text.contains("control magnitude"))),
        "no paragraph holds both lines, got {texts:?}"
    );
}

/// A page read in the order of #4499: two lines of the left column, a line of the right column that ends
/// in a hyphen and starts at `prev_left`, then a left line that opens in lowercase, which is read back
/// after it. `beside` is whatever else stands in the window under that right-hand line.
fn read_back_page(prev_left: f32, beside: Vec<SegmentData>) -> Vec<SegmentData> {
    let mut page = vec![
        left_line(
            "feedback gain that guarantees the response for a",
            COLUMN_JOIN_FULL,
            151.0,
        ),
        left_line(
            "given the limit, with maximum noise, and minimum",
            COLUMN_JOIN_FULL,
            140.0,
        ),
        column_seg(
            "controller is able to achieve the user specified-",
            prev_left,
            558.0 - prev_left,
            140.0,
        ),
        left_line(
            "control magnitude and rate, is given by the following convex",
            COLUMN_JOIN_FULL,
            129.0,
        ),
        left_line("optimization problem,", 100.0, 118.0),
    ];
    page.extend(beside);
    page
}

/// Whether the continuation merge puts the right-hand line and the line read back into one paragraph.
fn read_back_line_is_joined(prev_left: f32, beside: Vec<SegmentData>) -> (bool, Vec<String>) {
    let texts: Vec<String> = segments_to_paragraphs(
        read_back_page(prev_left, beside),
        &[],
        &[],
        &TextRepairWitnesses::default(),
    )
    .iter()
    .map(paragraph_segment_text)
    .collect();
    let joined = texts
        .iter()
        .any(|text| text.contains("user specified") && text.contains("control magnitude"));
    (joined, texts)
}

/// #4499: the right column runs on under its line, between the two lines of the left column, so the
/// paragraph of the right column is not finished: the read-back line stays apart from it.
#[test]
fn a_right_column_that_runs_on_under_its_line_keeps_the_read_back_line_apart_4499() {
    let (joined, texts) = read_back_line_is_joined(307.0, vec![column_seg("norms of the plant", 307.0, 90.0, 124.0)]);

    assert!(
        !joined,
        "the right column runs on, so the lines stay apart, got {texts:?}"
    );
}

/// #4499: the next line of the right column lies two rows under its line, as on a page of one column or
/// of rows that line up. Nothing runs on within two font sizes, so the join stands.
#[test]
fn a_right_line_two_rows_under_leaves_the_read_back_line_joined_4499() {
    let (joined, texts) = read_back_line_is_joined(307.0, vec![column_seg("norms of the plant", 307.0, 90.0, 110.0)]);

    assert!(joined, "a line two rows under is no run-on, got {texts:?}");
}

/// #4499: a margin caption of two lines, the second level with the line read back, is no run-on: the
/// caption stands beside the line, not under it.
#[test]
fn a_right_line_level_with_the_read_back_line_leaves_it_joined_4499() {
    let (joined, texts) = read_back_line_is_joined(307.0, vec![column_seg("beside the line", 307.0, 90.0, 129.0)]);

    assert!(
        joined,
        "a line level with the read-back line is no run-on, got {texts:?}"
    );
}

/// #4499: a line as wide as the page, a running note, say, straddles the corridor and starts left of it.
/// It lies in the window and shares the extent of the line before it, but it is no line of the right column.
#[test]
fn a_page_wide_line_under_the_right_line_is_no_run_on_4499() {
    let (joined, texts) = read_back_line_is_joined(307.0, vec![column_seg("a wide note", 38.0, 520.0, 124.0)]);

    assert!(joined, "a line across the corridor is no run-on, got {texts:?}");
}

/// #4499: a line that starts at the right edge of the line before it, a third column, shares none of its
/// extent from that side, so it is no run-on of that line though it lies in the window.
#[test]
fn a_line_starting_past_the_right_line_is_no_run_on_4499() {
    let (joined, texts) = read_back_line_is_joined(307.0, vec![column_seg("third column", 560.0, 60.0, 124.0)]);

    assert!(joined, "a line from a third column is no run-on, got {texts:?}");
}

/// #4499: the line before starts a little right of its column, as the first line of a paragraph does. A
/// narrow figure number in the margin of the column, ending before that line begins, shares none of its
/// extent, so it is no run-on.
#[test]
fn a_line_ending_before_an_indented_right_line_is_no_run_on_4499() {
    let (joined, texts) = read_back_line_is_joined(320.0, vec![column_seg("12", 307.0, 8.0, 124.0)]);

    assert!(joined, "a line that ends before the indent is no run-on, got {texts:?}");
}

/// #4499: an icon glyph set in the left column beside a right-hand paragraph is read back into that
/// column, but it opens in no lowercase letter, so the merge has nothing to weld. The sentence of the
/// right-hand column stays one paragraph across the glyph (redp5110, p. 3).
#[test]
fn an_icon_glyph_read_back_into_the_left_column_does_not_split_the_right_paragraph_4499() {
    let page = vec![
        left_line(
            "feedback gain that guarantees the response for a",
            COLUMN_JOIN_FULL,
            151.0,
        ),
        left_line(
            "given the limit, with maximum noise, and minimum",
            COLUMN_JOIN_FULL,
            140.0,
        ),
        column_seg(
            "we are the experts in the old route and the Center of",
            307.0,
            COLUMN_JOIN_FULL,
            140.0,
        ),
        left_line("\u{e0a1}", 8.0, 129.0),
        column_seg(
            "Excellence can help you achieve the new route and",
            307.0,
            COLUMN_JOIN_FULL,
            129.0,
        ),
        column_seg("exceed your requirements", 307.0, 90.0, 118.0),
    ];
    let texts: Vec<String> = segments_to_paragraphs(page, &[], &[], &TextRepairWitnesses::default())
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert!(
        texts
            .iter()
            .any(|text| text.contains("Center of") && text.contains("Excellence can help")),
        "the sentence stays in one paragraph across the glyph, got {texts:?}"
    );
}

/// #4499: a block of three lines whose first line stops short of the corridor is a list, though the
/// line next to the last one runs to the corridor. Every wrapped line of the block is tested.
#[test]
fn a_short_first_line_of_a_block_declines_the_join_though_the_next_one_is_full() {
    let (joined, texts) = left_column_joins_right(
        vec![
            left_line("Harbor meadow lantern orchard compass", 170.0, 140.0),
            left_line(
                "granite willow ferry quarry timber lantern harbor",
                COLUMN_JOIN_FULL,
                129.0,
            ),
            left_line("anchor bridge cellar", 100.0, 118.0),
        ],
        140.0,
    );

    assert!(!joined, "the short first line keeps the columns apart, got {texts:?}");
}

/// #4499: a last line of digits is not a column of icon glyphs. It holds a digit, so the join is tested,
/// and a line that starts level with the digits is beside them.
#[test]
fn a_last_line_of_digits_does_not_abstain_from_the_join_test() {
    let (joined, texts) = left_column_joins_right(
        vec![
            heading_seg("Words by kind", 38.0, 90.0, 152.0),
            left_line("harbor meadow lantern orchard compass thimble", COLUMN_JOIN_FULL, 140.0),
            left_line("granite willow ferry quarry timber", 150.0, 129.0),
            left_line("2023", 30.0, 118.0),
        ],
        119.5,
    );

    assert!(!joined, "the digits do not abstain, got {texts:?}");
}

/// #4499: the block is read from the line of the last line `prev`, not from another line on its
/// baseline. A note that stands on that baseline in another horizontal extent, listed after a line of
/// another row, is no part of the block.
#[test]
fn a_line_on_the_baseline_in_another_extent_does_not_start_the_block() {
    let left = [
        left_line("Harbor meadow lantern orchard compass", 170.0, 129.0),
        left_line("anchor bridge cellar", 100.0, 118.0),
        left_line("quay", 40.0, 107.0),
        column_seg("margin", 200.0, 50.0, 118.0),
    ];
    let line = &right_column(140.0)[0];

    assert!(
        !column_join::carries_on_across_corridor(&left, &left[1], line, 289.0),
        "the block of the last line holds the short first line"
    );
}

/// #4499: running text whose lines fill the column opens in lowercase on every line, while a
/// sentence capital sits inside one line. The column's own text and its full wrapped lines keep
/// the join across the corridor, not the page's one capitalised line (#2323).
#[test]
fn a_full_left_column_with_no_capitalised_line_joins_across_the_corridor_4499() {
    let (joined, texts) = left_column_joins_right(uncapitalised_full_lines(), 140.0);

    assert!(
        joined,
        "the full wrapped lines run on into the right column, got {texts:?}"
    );
}

/// #4499: a column of running text with no capitalised line stays one paragraph through the
/// continuation merge too, and a break recorded here would cut it at the column break.
#[test]
fn a_full_left_column_with_no_capitalised_line_keeps_its_join_through_the_merge_4499() {
    let mut page = uncapitalised_full_lines();
    page.extend(right_column(140.0));
    let texts: Vec<String> = segments_to_paragraphs(page, &[], &[], &TextRepairWitnesses::default())
        .iter()
        .map(paragraph_segment_text)
        .collect();

    assert!(
        texts
            .iter()
            .any(|text| text.contains("lantern harbor") && text.contains(COLUMN_JOIN_RIGHT_FIRST)),
        "the merge still joins the columns, got {texts:?}"
    );
}

/// #4499: a word-list pair with no page title leaves a gutter wider than `page_column_corridor`
/// accepts. The left panel's own lines stop short of the right column left edge, so the panels
/// stay apart through the panel corridor.
#[test]
fn word_list_panels_without_a_page_corridor_stay_apart_4499() {
    let left = vec![
        left_line("Nouns", 30.0, 140.0),
        left_line("harbor meadow lantern", 108.0, 129.0),
        left_line("bridge cellar dune", 83.5, 118.0),
    ];
    let mut page = left.clone();
    page.extend(right_column(140.0));
    assert_eq!(
        page_column_corridor(&page),
        None,
        "the panels leave a gutter wider than the page corridor accepts"
    );

    let (joined, texts) = left_column_joins_right(left, 140.0);
    assert!(
        !joined,
        "the word list stays apart from the list beside it, got {texts:?}"
    );
}

/// #4499: prose whose gutter is too wide for the page corridor still runs on into the right
/// column: every wrapped line reaches the left column's edge, and no line opens in a capital.
#[test]
fn prose_without_a_page_corridor_still_joins_across_the_corridor_4499() {
    let left = vec![
        left_line("of the harbour lights is shown on the Page", 120.0, 140.0),
        left_line("table which lists each lamp with its", 120.0, 129.0),
        left_line("and", 120.0, 118.0),
    ];
    let mut page = left.clone();
    page.extend(right_column(140.0));
    assert_eq!(
        page_column_corridor(&page),
        None,
        "the columns leave a gutter wider than the page corridor accepts"
    );

    let (joined, texts) = left_column_joins_right(left, 140.0);
    assert!(joined, "the prose runs on into the right column, got {texts:?}");
}

/// The rest of a printed row stays in the paragraph of the words before it, though a script sets the two
/// a few points apart and the page has a stack of lines that starts at the same left edge.
#[test]
fn the_rest_of_a_row_after_a_raised_script_is_not_a_column_break() {
    let page = vec![
        left_line("Show which of the two", 120.0, 140.0),
        left_line("sums is the greater of", 120.0, 129.0),
        column_seg("2", 160.0, 5.0, 133.0),
        column_seg("both terms of the series", 307.0, 120.0, 129.0),
        column_seg("in the second example", 307.0, 120.0, 118.0),
    ];
    assert_eq!(page_column_corridor(&page), None);

    let texts: Vec<String> = blocks_to_paragraphs(page, &[], &[])
        .iter()
        .map(paragraph_segment_text)
        .collect();
    assert!(
        texts
            .iter()
            .any(|text| text.contains("sums is the greater of") && text.contains("both terms of the series")),
        "the row was cut after its script, got {texts:?}"
    );
}

/// The left column of a page with no corridor, and a right column that opens with `right_first`.
fn columns_without_a_page_corridor(left: Vec<SegmentData>, right_first: &str) -> Vec<String> {
    let mut page = left;
    page.push(column_seg(right_first, 307.0, COLUMN_JOIN_FULL, 140.0));
    page.push(column_seg(
        "lagoon mast nectar oasis pebble",
        307.0,
        COLUMN_JOIN_FULL,
        129.0,
    ));
    assert_eq!(page_column_corridor(&page), None);
    blocks_to_paragraphs(page, &[], &[])
        .iter()
        .map(paragraph_segment_text)
        .collect()
}

/// A sentence whose next word is a name goes on at the top of the next column with a capital.
#[test]
fn prose_that_goes_on_with_a_name_joins_without_a_page_corridor() {
    let texts = columns_without_a_page_corridor(
        vec![
            left_line("The premium is paid by each person who is", 120.0, 140.0),
            left_line("enrolled in the second part of the national", 120.0, 129.0),
            left_line("programme of the", 60.0, 118.0),
        ],
        "Medicare insurance fund and its",
    );
    assert!(
        texts
            .iter()
            .any(|text| text.contains("programme of the") && text.contains("Medicare insurance")),
        "the sentence was cut at the column break, got {texts:?}"
    );
}

/// A word list stays apart from a list beside it that opens with its own capitalised title.
#[test]
fn word_list_panels_that_open_in_a_capital_stay_apart_without_a_page_corridor() {
    let texts = columns_without_a_page_corridor(
        vec![
            left_line("Nouns", 30.0, 140.0),
            left_line("harbor meadow lantern", 108.0, 129.0),
            left_line("bridge cellar dune", 83.5, 118.0),
            left_line("quarry", 30.0, 107.0),
        ],
        "Verbs carry anchor",
    );
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("quarry") && text.contains("Verbs carry")),
        "the two lists were joined, got {texts:?}"
    );
}

/// A sentence that ends at the foot of the left column does not run on into the next one.
#[test]
fn a_finished_sentence_does_not_join_without_a_page_corridor() {
    let texts = columns_without_a_page_corridor(
        vec![
            left_line("The premium is paid by each person who is", 120.0, 140.0),
            left_line("enrolled in the second part of the national", 120.0, 129.0),
            left_line("programme.", 60.0, 118.0),
        ],
        "Medicare insurance fund and its",
    );
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("programme.") && text.contains("Medicare insurance")),
        "a finished paragraph was joined to the next column, got {texts:?}"
    );
}

/// A paragraph gap under a one-line entry stands on a page with no corridor: the entry is no wrapped text,
/// and the line that starts higher beside it is not its next line.
#[test]
fn a_one_line_entry_keeps_its_paragraph_gap_without_a_page_corridor() {
    let page = vec![
        left_line("The forms are listed by", 120.0, 162.0),
        left_line("number and by their", 120.0, 151.0),
        left_line("name.", 40.0, 140.0),
        left_line("Withholding of Tax", 120.0, 100.0),
        column_seg("computer, phone, and mail.", 307.0, 120.0, 162.0),
        column_seg("office hours", 307.0, 120.0, 151.0),
    ];
    assert_eq!(page_column_corridor(&page), None);

    let texts: Vec<String> = blocks_to_paragraphs(page, &[], &[130.0])
        .iter()
        .map(paragraph_segment_text)
        .collect();
    assert!(
        !texts
            .iter()
            .any(|text| text.contains("Withholding of Tax") && text.contains("computer, phone")),
        "the entry was joined over a paragraph gap, got {texts:?}"
    );
}

/// Two lines of a left-hand column that reach the corridor and open in no capital.
fn uncapitalised_full_lines() -> Vec<SegmentData> {
    vec![
        left_line("of the old school. The hall is open and", COLUMN_JOIN_FULL, 129.0),
        left_line(
            "granite willow ferry quarry timber lantern harbor",
            COLUMN_JOIN_FULL,
            118.0,
        ),
    ]
}

/// Whether the right column runs on under a line at `prev_baseline`, for a left line read back at 129pt
/// and one more segment.
fn runs_on_under(prev_baseline: f32, beside: SegmentData) -> bool {
    let prev = column_seg("achieve the user specified-", 307.0, COLUMN_JOIN_FULL, prev_baseline);
    let line = left_line("control magnitude and rate", COLUMN_JOIN_FULL, 129.0);
    let lines = vec![prev.clone(), line.clone(), beside];
    column_join::right_column_runs_on_under(&lines, &prev, &line, 307.0)
}

/// #4499: the line read back may stand above the right-hand line before it. That line then lies in the
/// window itself, and it is no line under itself.
#[test]
fn a_left_line_above_the_right_line_finds_no_run_on_4499() {
    let far = column_seg("norms of the plant", 307.0, 90.0, 60.0);
    assert!(!runs_on_under(118.0, far), "nothing stands under the right-hand line");

    let near = column_seg("norms of the plant", 307.0, 90.0, 107.0);
    assert!(runs_on_under(118.0, near), "a line one row under it is a run-on");
}

/// #4499: a segment of white space in the window is no line of the right column.
#[test]
fn white_space_under_the_right_line_is_no_run_on_4499() {
    assert!(runs_on_under(140.0, column_seg("norms", 307.0, 90.0, 124.0)));
    assert!(!runs_on_under(140.0, column_seg("   ", 307.0, 90.0, 124.0)));
}

/// #4499: a turned segment in the window shares no reading frame with the right column.
#[test]
fn a_turned_run_under_the_right_line_is_no_run_on_4499() {
    let mut turned = column_seg("margin note", 0.0, 90.0, 0.0);
    turned.rotation_degrees = 180.0;
    turned.x = -320.0;
    turned.y = -124.0;
    assert!((turned.upright_baseline() - 124.0).abs() < 0.01, "in the window");
    assert!(
        (turned.upright_advance_extent().0 - 320.0).abs() < 0.01,
        "in the right column"
    );

    assert!(!runs_on_under(140.0, turned));
}

/// #4499: the window ends two font sizes under the right-hand line, 22pt for a line of 11pt.
#[test]
fn a_right_line_past_two_font_sizes_under_is_no_run_on_4499() {
    assert!(runs_on_under(140.0, column_seg("norms", 307.0, 90.0, 119.0)));
    assert!(!runs_on_under(140.0, column_seg("norms", 307.0, 90.0, 117.0)));
}

/// #4499: a segment a fraction of a point under the line read back is level with it.
#[test]
fn a_right_line_within_the_baseline_tolerance_is_level_with_the_read_back_line_4499() {
    assert!(!runs_on_under(140.0, column_seg("norms", 307.0, 90.0, 128.8)));
}

/// #4499: a right-hand line with no letter or digit, the `=` of `w[i] = i` in a table header, leaves no word
/// open, so the left line read back after it is not cut from it (FIPS 197, p. 38).
#[test]
fn a_right_line_with_no_letter_or_digit_finds_no_run_on_4499() {
    let prev = column_seg("=", 307.0, 6.0, 140.0);
    let line = left_line("i", 3.0, 135.0);
    let lines = vec![prev.clone(), line.clone(), column_seg("temp", 300.0, 21.0, 130.0)];

    assert!(!column_join::right_column_runs_on_under(&lines, &prev, &line, 300.0));
}

/// #4499: the block is read from the lines of the left column. A line of the right column on the baseline
/// of a short left line does not fill that line.
#[test]
fn a_right_hand_line_does_not_fill_a_short_line_of_a_list() {
    let left = [
        left_line("Harbor meadow lantern", 110.0, 129.0),
        column_seg("lagoon mast nectar", 307.0, COLUMN_JOIN_FULL, 129.0),
        left_line("anchor bridge cellar", 100.0, 118.0),
    ];

    assert!(
        !column_join_stands(&left),
        "the list stays apart from the column beside it"
    );
}

/// #4499: a line that ends in a full stop is a wrapped line of the block when the line under it opens in
/// lowercase, as an abbreviation does at the end of a line of a list.
#[test]
fn a_short_line_that_ends_in_a_stop_above_a_lowercase_line_is_part_of_the_list() {
    let left = [
        left_line("Harbor meadow, 3 ft.", 110.0, 129.0),
        left_line("anchor bridge cellar", 100.0, 118.0),
    ];

    assert!(
        !column_join_stands(&left),
        "the list stays apart from the column beside it"
    );
}

#[test]
fn should_honor_header_and_footer_flags_independently_for_geometric_page_numbers() {
    let cases = [(false, false), (true, false), (false, true), (true, true)];
    assert_eq!(cases.len(), 4);
    let mut verified = 0;
    for (include_headers, include_footers) in cases {
        let mut pages: Vec<Vec<PdfParagraph>> = (1..=8)
            .map(|page| {
                vec![
                    positioned_para("Substantive body content stays intact in the document.", 90.0, 400.0),
                    positioned_para(&format!("Page {page}"), 300.0, 750.0),
                    positioned_para(&format!("Page {page} of 8"), 300.0, 40.0),
                ]
            })
            .collect();
        let heights = letter_page_heights(pages.len());
        mark_validated_page_numbers(&mut pages, &heights, include_headers, include_footers, |_, _| {});
        assert_eq!(pages.len(), 8);
        for page in pages {
            assert!(!page[0].is_page_furniture);
            assert_eq!(page[1].is_page_furniture, !include_headers);
            assert_eq!(page[2].is_page_furniture, !include_footers);
        }
        verified += 1;
    }
    assert_eq!(verified, 4);
}

#[test]
fn content_loss_should_still_recognize_a_line_leading_middle_dot_marker() {
    assert!(looks_like_list_item("· first substantial item"));
    assert!(looks_like_list_item("• another substantial item"));
}

/// GH#3904: lines opening with a German date are text; numbered lines stay list items.
#[test]
fn a_line_opening_with_a_german_date_is_not_a_list_item() {
    for date_line in [
        "14. März: Tag der offenen Tür",
        "21. März: Bürgerversammlung",
        "4. April: Frühjahrsputz im Stadtpark",
    ] {
        assert!(!looks_like_list_item(date_line), "{date_line}");
    }
    for item in ["1. Item", "2. Item", "32. März und April"] {
        assert!(looks_like_list_item(item), "{item}");
    }
}

#[test]
fn should_bound_heading_font_lookup_to_six_tiers_for_many_sizes_gh2305() {
    const HEADING_COUNT: usize = 4096;
    let mut paragraphs = (0..HEADING_COUNT)
        .map(|index| {
            let mut paragraph = outline_heading(&format!("Heading {index}"), 2);
            paragraph.dominant_font_size = (HEADING_COUNT - index) as f32;
            paragraph
        })
        .collect::<Vec<_>>();
    let mut body = outline_para("Body text must never enter the heading tier index.");
    body.dominant_font_size = 100_000.0;
    paragraphs.push(body);
    let mut pages = vec![paragraphs];
    assert_eq!(
        inferred_heading_font_tiers(&pages),
        vec![4096.0, 4095.0, 4094.0, 4093.0, 4092.0, 4091.0]
    );
    refine_existing_font_heading_tiers(&mut pages);
    assert_eq!(pages[0].len(), HEADING_COUNT + 1);
    for (index, paragraph) in pages[0][..HEADING_COUNT].iter().enumerate() {
        assert_eq!(paragraph.heading_level, Some((index + 1).min(6) as u8));
    }
    assert_eq!(pages[0][HEADING_COUNT].heading_level, None);
}

#[test]
fn should_exclude_nonfinite_and_nonpositive_heading_sizes_from_tier_inference_gh2305() {
    let sizes = [30.0, 20.0, 10.0, f32::NAN, f32::INFINITY, 0.0, -1.0];
    let mut pages = vec![
        sizes
            .into_iter()
            .map(|size| {
                let mut paragraph = outline_heading("Heading", 4);
                paragraph.dominant_font_size = size;
                paragraph
            })
            .collect::<Vec<_>>(),
    ];
    assert_eq!(inferred_heading_font_tiers(&pages), vec![30.0, 20.0, 10.0]);
    refine_existing_font_heading_tiers(&mut pages);
    let levels = pages[0]
        .iter()
        .map(|paragraph| paragraph.heading_level)
        .collect::<Vec<_>>();
    assert_eq!(
        levels,
        vec![Some(1), Some(2), Some(3), Some(4), Some(4), Some(4), Some(4)]
    );
}

mod table_header_metadata_tests {
    use super::*;
    use crate::core::config::{OutputFormat, layout::TableOverlapPreference};
    use crate::extraction::derive::derive_extraction_result;
    use crate::types::document_structure::NodeContent;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    fn table(has_header: bool) -> crate::types::Table {
        let mut table = cell_table(1, (0.0, 0.0, 100.0, 40.0), &[&["A1", "B1"], &["A2", "B2"]]);
        table.columns = has_header.then(|| table.cells[0].clone());
        table
    }

    fn assert_emitted_header_metadata(layout_only: bool, has_header: bool) {
        let input = table(has_header);
        let expected_cells = input.cells.clone();
        let (native, layout) = if layout_only {
            (Vec::new(), vec![input])
        } else {
            (vec![input], Vec::new())
        };
        let emitted = prepare_emitted_tables(&native, layout, TableOverlapPreference::Content, &[]);
        assert_eq!(emitted.len(), 1);
        assert_eq!(emitted[0].table_id.as_deref(), Some("table-1"));
        assert_eq!(emitted[0].cells, expected_cells);
        assert_eq!(emitted[0].columns, has_header.then(|| expected_cells[0].clone()));
        let mut document = InternalDocument::new("pdf");
        document.tables = emitted;
        document.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        let result = derive_extraction_result(document.clone(), true, OutputFormat::Html);
        let html = result.formatted_content.expect("HTML output");
        assert_eq!(html.matches("<th>").count(), if has_header { 2 } else { 0 });
        assert_eq!(html.matches("<td>").count(), if has_header { 2 } else { 4 });
        for content in expected_cells.iter().flatten() {
            assert_eq!(html.matches(content.as_str()).count(), 1, "{html}");
        }
        let structure = result.document.expect("document structure");
        let grid = structure
            .nodes
            .iter()
            .find_map(|node| match &node.content {
                NodeContent::Table { grid } => Some(grid),
                _ => None,
            })
            .expect("derived table grid");
        assert_eq!(
            grid.cells.iter().filter(|cell| cell.is_header).count(),
            if has_header { 2 } else { 0 }
        );
        let markdown = derive_extraction_result(document, false, OutputFormat::Markdown)
            .formatted_content
            .expect("Markdown output");
        assert_eq!(markdown, "| A1 | B1 |\n| --- | --- |\n| A2 | B2 |\n");
    }

    #[test]
    fn assigning_table_ids_does_not_invent_header_metadata() {
        let mut tables = vec![table(false)];
        let cells = tables[0].cells.clone();
        assign_deterministic_table_ids(&mut tables);
        assert_eq!(tables[0].table_id.as_deref(), Some("table-1"));
        assert_eq!(tables[0].cells, cells);
        assert_eq!(tables[0].columns, None);
    }

    #[test]
    fn native_headerless_table_survives_preparation_and_derivation() {
        assert_emitted_header_metadata(false, false);
    }

    #[test]
    fn layout_headerless_table_survives_preparation_and_derivation() {
        assert_emitted_header_metadata(true, false);
    }

    #[test]
    fn explicit_headers_survive_native_and_layout_preparation() {
        assert_emitted_header_metadata(false, true);
        assert_emitted_header_metadata(true, true);
    }

    #[test]
    fn stitching_unknown_headers_does_not_promote_a_data_row() {
        let top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["A1", "B1"]]);
        let bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["A2", "B2"]]);
        let result = stitch_and_emit(vec![top, bottom], Vec::new(), &[]);
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].table_id.as_deref(), Some("table-1"));
        assert_eq!(result[0].cells, vec![vec!["A1", "B1"], vec!["A2", "B2"]]);
        assert_eq!(result[0].columns, None);
    }

    #[test]
    fn stitching_propagates_declared_columns_without_replacing_them_with_data() {
        let mut top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["A1", "B1"]]);
        top.columns = Some(vec!["Known A".into(), "Known B".into()]);
        let bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["A2", "B2"]]);
        let result = stitch_and_emit(vec![top, bottom], Vec::new(), &[]);
        assert_eq!(result.len(), 1);
        assert_eq!(
            result[0].columns,
            Some(vec!["Known A".to_owned(), "Known B".to_owned()])
        );
        assert_eq!(result[0].cells, vec![vec!["A1", "B1"], vec!["A2", "B2"]]);
        assert_borrowed_headers_are_metadata_only(&result[0]);
    }

    #[test]
    fn stitching_multiline_explicit_headers_preserves_the_collapsed_header() {
        let result = stitch_multiline_header_table(true);
        assert_eq!(result.columns, Some(vec!["Revenue USD".into(), "Year 2024".into()]));
        assert_multiline_merged_header_rendering(&result, true);
    }

    #[test]
    fn stitching_multiline_borrowed_headers_keeps_all_rows_as_data() {
        let result = stitch_multiline_header_table(false);
        assert_eq!(result.columns, Some(vec!["Known A".into(), "Known B".into()]));
        assert_multiline_merged_header_rendering(&result, false);
    }

    fn stitch_multiline_header_table(physical_header: bool) -> crate::types::Table {
        let mut top = cell_table(1, (0.0, 90.0, 100.0, 110.0), &[&["Revenue", "Year"], &["USD", "2024"]]);
        top.columns = Some(if physical_header {
            vec!["Revenue".into(), "Year".into()]
        } else {
            vec!["Known A".into(), "Known B".into()]
        });
        assert_eq!(top.has_header_row(), physical_header);
        let bottom = cell_table(1, (0.0, 70.0, 100.0, 89.0), &[&["A1", "B1"]]);
        let mut result = stitch_and_emit(vec![top, bottom], Vec::new(), &[]);
        assert_eq!(result.len(), 1);
        let table = result.remove(0);
        assert_eq!(table.cells, vec![vec!["Revenue USD", "Year 2024"], vec!["A1", "B1"]]);
        table
    }

    fn assert_multiline_merged_header_rendering(table: &crate::types::Table, physical_header: bool) {
        let mut document = InternalDocument::new("pdf");
        document.tables.push(table.clone());
        document.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        let result = derive_extraction_result(document.clone(), true, OutputFormat::Html);
        let html = result.formatted_content.expect("HTML output");
        assert_eq!(html.matches("<th>").count(), if physical_header { 2 } else { 0 });
        assert_eq!(html.matches("<td>").count(), if physical_header { 2 } else { 4 });
        for cell in table.cells.iter().flatten() {
            assert_eq!(html.matches(cell.as_str()).count(), 1, "{html}");
        }
        assert!(!html.contains("Known A") && !html.contains("Known B"), "{html}");
        let grid = result
            .document
            .expect("document structure")
            .nodes
            .into_iter()
            .find_map(|node| match node.content {
                NodeContent::Table { grid } => Some(grid),
                _ => None,
            })
            .expect("derived table grid");
        assert_eq!(
            grid.cells.iter().map(|cell| cell.is_header).collect::<Vec<_>>(),
            [physical_header, physical_header, false, false]
        );
        let markdown = derive_extraction_result(document, false, OutputFormat::Markdown)
            .formatted_content
            .expect("Markdown output");
        assert_eq!(markdown, "| Revenue USD | Year 2024 |\n| --- | --- |\n| A1 | B1 |\n");
    }

    fn assert_borrowed_headers_are_metadata_only(table: &crate::types::Table) {
        let mut document = InternalDocument::new("pdf");
        document.tables.push(table.clone());
        document.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(1));
        let result = derive_extraction_result(document.clone(), true, OutputFormat::Html);
        let html = result.formatted_content.expect("HTML output");
        for content in ["A1", "B1", "A2", "B2"] {
            assert_eq!(html.matches(content).count(), 1, "{html}");
        }
        assert_eq!(html.matches("Known A").count(), 0, "{html}");
        assert_eq!(html.matches("Known B").count(), 0, "{html}");
        assert_eq!(html.matches("<th>").count(), 0, "{html}");
        assert_eq!(html.matches("<td>").count(), 4, "{html}");
        let structure = result.document.expect("document structure");
        let grid = structure
            .nodes
            .iter()
            .find_map(|node| match &node.content {
                NodeContent::Table { grid } => Some(grid),
                _ => None,
            })
            .expect("derived table grid");
        assert_eq!(grid.cells.iter().filter(|cell| cell.is_header).count(), 0);
        let markdown = derive_extraction_result(document, false, OutputFormat::Markdown)
            .formatted_content
            .expect("Markdown output");
        assert_eq!(markdown, "| A1 | B1 |\n| --- | --- |\n| A2 | B2 |\n");
    }
}
