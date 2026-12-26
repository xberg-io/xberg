use super::*;

/// No untagged tier above the largest tagged heading → no promotion.
#[test]
fn promote_title_no_candidate_leaves_map_unchanged() {
    let pages = vec![vec![
        role_seg("Heading", 18.0, true, Some(1)),
        role_seg("body", 12.0, false, None),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    let before = map.clone();
    assert!(!promote_untagged_document_title(&mut map, &pages));
    assert_eq!(map, before);
}

/// A non-bold large tier (e.g. a pull quote) must not be mistaken for a title.
#[test]
fn promote_title_requires_bold() {
    let pages = vec![vec![
        role_seg("large quote", 28.0, false, None),
        role_seg("Heading", 18.0, true, Some(1)),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(!promote_untagged_document_title(&mut map, &pages));
}

/// A large tier appearing only after page 0 is not a document title.
#[test]
fn promote_title_requires_first_page() {
    let pages = vec![
        vec![role_seg("Heading", 18.0, true, Some(1))],
        vec![role_seg("Big banner later", 28.0, true, None)],
    ];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(!promote_untagged_document_title(&mut map, &pages));
}

/// A mid-word split (e.g. "Text" extracted as "Te" + "xt", same role and
/// font size, immediately adjacent) must count as one logical block, not
/// two — otherwise a font-encoding artifact inflates the apparent
/// document size past the sparsity floor.
#[test]
fn count_logical_blocks_merges_same_role_same_size_runs() {
    let pages = vec![vec![
        role_seg("Big", 24.0, false, Some(1)),
        role_seg("Small Text", 12.0, true, Some(2)),
        role_seg("Te", 24.0, false, Some(1)),
        role_seg("xt", 24.0, false, Some(1)),
    ]];
    assert_eq!(
        count_logical_blocks(&pages),
        3,
        "the split \"Te\"+\"xt\" run must collapse into a single block"
    );
}

/// Segments with different assigned roles never merge, even at the same
/// font size.
#[test]
fn count_logical_blocks_does_not_merge_different_roles() {
    let pages = vec![vec![
        role_seg("Heading", 18.0, true, Some(1)),
        role_seg("more heading text", 18.0, true, Some(2)),
    ]];
    assert_eq!(count_logical_blocks(&pages), 2);
}

/// Sparse document where the structure tree tags every block as a heading
/// with no body tier at all (a document with just a couple of heading-tagged
/// lines and nothing else) must have every role suppressed rather than trusted.
#[test]
fn suppress_all_heading_roles_fires_when_sparse_and_all_tagged() {
    let mut pages = vec![vec![
        role_seg("Big", 24.0, false, Some(1)),
        role_seg("Small Text", 12.0, true, Some(2)),
        role_seg("Te xt", 24.0, false, Some(1)),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(suppress_all_heading_roles_when_sparse_and_untrusted(
        &mut map, &mut pages
    ));

    assert!(
        map.iter().all(|(_, level)| level.is_none()),
        "heading map must be fully suppressed; got: {map:?}"
    );
    for page in &pages {
        for seg in page {
            assert_eq!(
                seg.assigned_role, None,
                "assigned_role must be cleared on every segment"
            );
        }
    }
}

/// A sparse document with one tagged heading and one untagged body
/// paragraph (the `issue-987-test.pdf` shape: "Big"/"Te xt" tagged,
/// "Small Text" untagged — 3 total blocks) must ALSO be suppressed: a mix
/// of heading and body tiers on that few blocks is not enough evidence
/// that the tagging is trustworthy, matching GT for that fixture (plain
/// "Big Text"/"Small Text", no headings at all).
#[test]
fn suppress_all_heading_roles_fires_when_sparse_with_body_tier() {
    let mut pages = vec![vec![
        role_seg("Title", 24.0, true, Some(1)),
        role_seg("body text", 12.0, false, None),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(suppress_all_heading_roles_when_sparse_and_untrusted(
        &mut map, &mut pages
    ));
    assert_eq!(pages[0][0].assigned_role, None, "tagged role must be cleared");
}

/// A sparse document with no heading roles at all must not be touched —
/// there is nothing to suppress.
#[test]
fn suppress_all_heading_roles_does_not_fire_with_no_headings() {
    let mut pages = vec![vec![
        role_seg("body text one", 12.0, false, None),
        role_seg("body text two", 12.0, false, None),
    ]];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(!suppress_all_heading_roles_when_sparse_and_untrusted(
        &mut map, &mut pages
    ));
}

/// At or above the sparsity floor, an all-heading-tagged document is left
/// alone even with no body tier — larger documents are trusted.
#[test]
fn suppress_all_heading_roles_does_not_fire_at_or_above_floor() {
    // Alternate heading/body role so each segment is a distinct logical
    // block under `count_logical_blocks` rather than collapsing into one. ~keep
    let mut pages = vec![
        (0..MIN_BLOCKS_FOR_FONT_HEADING)
            .map(|i| {
                if i % 2 == 0 {
                    role_seg(&format!("Heading {i}"), 18.0, true, Some(1))
                } else {
                    role_seg(&format!("Body paragraph {i}."), 12.0, false, None)
                }
            })
            .collect(),
    ];
    let mut map = build_heading_map_from_assigned_roles(&pages);
    assert!(!suppress_all_heading_roles_when_sparse_and_untrusted(
        &mut map, &mut pages
    ));
    assert_eq!(
        pages[0][0].assigned_role,
        Some(1),
        "role must be untouched at/above the floor"
    );
}

/// Role demotion mirrors the map shift on segments (bridge.rs reads roles directly).
#[test]
fn demote_assigned_roles_shifts_and_caps() {
    let mut pages = vec![vec![
        role_seg("h1", 18.0, true, Some(1)),
        role_seg("h6", 8.0, true, Some(6)),
        role_seg("body", 12.0, false, None),
    ]];
    demote_assigned_roles(&mut pages);
    assert_eq!(pages[0][0].assigned_role, Some(2));
    assert_eq!(pages[0][1].assigned_role, Some(6), "level 6 must cap, not overflow");
    assert_eq!(pages[0][2].assigned_role, None);
}

#[test]
fn assigned_sal_annotation_role_is_demoted() {
    let paragraphs = process_heuristic_segments(vec![role_seg("__inout_bcount_full(n)", 12.0, false, Some(2))]);
    assert_eq!(paragraphs[0].heading_level, None);
}

#[test]
fn assigned_identifier_heading_role_is_preserved() {
    let paragraphs = blocks_to_paragraphs(
        vec![role_seg("__in_section", 12.0, false, Some(2))],
        &[(12.0, None)],
        &[],
    );
    assert_eq!(paragraphs[0].heading_level, Some(2));
}

/// Regression for #1386 (defect #290). Four consecutive numbered subsection
/// headings share a font size, a weight and an even one-line-height spacing,
/// so `font_change`, `role_change`, `bold_change` and `crossed_gap` are all
/// false — and `looks_like_list_item` deliberately returns `false` for
/// numbered section headings, removing the last boundary. Before the fix the
/// grouper emitted ONE paragraph with all four headings concatenated.
#[test]
fn consecutive_numbered_section_headings_are_separate_paragraphs() {
    let segments = vec![
        body_line_seg("1.3 Gasinstallatie", 700.0),
        body_line_seg("1.4 Elektrische installatie", 686.0),
        body_line_seg("1.5 Waterinstallatie", 672.0),
        body_line_seg("1.6 Ventilatie", 658.0),
    ];

    let paragraphs = blocks_to_paragraphs(segments, &[(11.0, None)], &[]);

    assert_eq!(
        paragraphs.len(),
        4,
        "each numbered subsection heading must be its own element"
    );
    assert_eq!(paragraph_segment_text(&paragraphs[0]), "1.3 Gasinstallatie");
    assert_eq!(paragraph_segment_text(&paragraphs[1]), "1.4 Elektrische installatie");
    assert_eq!(paragraph_segment_text(&paragraphs[2]), "1.5 Waterinstallatie");
    assert_eq!(paragraph_segment_text(&paragraphs[3]), "1.6 Ventilatie");
}

/// End-to-end through the grouper AND `merge_continuation_paragraphs`: no
/// heading ends in `.?!:;`, so the merge pass would re-join the run the
/// grouper just split unless it also guards on numbered section starts.
#[test]
fn consecutive_numbered_section_headings_survive_continuation_merge() {
    let segments = vec![
        body_line_seg("1.3 Gasinstallatie", 700.0),
        body_line_seg("1.4 Elektrische installatie", 686.0),
        body_line_seg("1.5 Waterinstallatie", 672.0),
        body_line_seg("1.6 Ventilatie", 658.0),
    ];

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        4,
        "the continuation merge must not re-join numbered section headings"
    );
}

/// The over-fire guard for #1386: a two-line prose paragraph whose second
/// line opens with a bare year must stay ONE paragraph. The looser
/// `starts_with_section_number` returns `true` for "2024 was een druk jaar";
/// the fix deliberately uses `is_numbered_section_heading`, which does not.
#[test]
fn prose_starting_with_a_year_stays_one_paragraph() {
    let segments = vec![
        body_line_seg("Het bestuur meldt", 700.0),
        body_line_seg("2024 was een druk jaar", 686.0),
    ];

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        1,
        "prose beginning with a bare year is not a section heading"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "Het bestuur meldt 2024 was een druk jaar"
    );
}

/// Regression for #1467: a numbered section heading, followed by unrelated
/// bold text at the same size, weight and line spacing, is welded to it.
/// Every other break signal is false here -- `font_change`, `role_change`
/// and `bold_change` all compare equal values, `crossed_gap` has no gaps to
/// find, and `looks_like_list_item` deliberately rejects numbered section
/// headings -- so only `follows_section` (backed by `heading_wraps_onto`
/// ruling out a mid-heading wrap) can separate them. Run through
/// `segments_to_paragraphs`, not `blocks_to_paragraphs`: the continuation
/// merge that runs immediately afterward would silently re-join exactly
/// this split unless it also refuses to absorb a heading it did not open.
#[test]
fn numbered_section_heading_is_split_from_the_callout_that_follows_it() {
    let heading = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 700.0 - 12.0,
        ..column_seg("1.1.1 Pictogrammen in het installatievoorschrift", 72.0, 170.0, 700.0)
    };
    let callout = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 684.0 - 12.0,
        ..column_seg("VOORZICHTIG / BELANGRIJK", 72.0, 90.0, 684.0)
    };
    let body1 = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 668.0 - 12.0,
        ..column_seg("Procedures die niet worden opgevolgd kunnen letsel", 72.0, 190.0, 668.0)
    };
    let body2 = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 652.0 - 12.0,
        ..column_seg("of schade veroorzaken aan de installatie of de", 72.0, 190.0, 652.0)
    };
    let body3 = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 636.0 - 12.0,
        ..column_seg("gebruiker van het toestel indien genegeerd", 72.0, 190.0, 636.0)
    };

    let paragraphs = segments_to_paragraphs(
        vec![heading, callout, body1, body2, body3],
        &[(12.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "the numbered heading must split from the callout and body text that follow it"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "1.1.1 Pictogrammen in het installatievoorschrift",
        "the heading must be its own element, not fused with the callout"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "VOORZICHTIG / BELANGRIJK Procedures die niet worden opgevolgd kunnen letsel \
         of schade veroorzaken aan de installatie of de gebruiker van het toestel indien genegeerd",
        "the callout and following body text must survive as a separate element from the heading"
    );
}

/// GH#1608: `ARTIKEL 1.` shares font, size, weight and leading with the part
/// header above it, so the numbered-heading predicate is the only boundary
/// signal available -- and it could not see a heading whose number is not the
/// first token. Asserted through `segments_to_paragraphs`, which runs the
/// grouper AND the continuation merge, because a split made by one is
/// routinely undone by the other.
#[test]
fn keyword_numbered_heading_splits_from_the_part_header_above_it() {
    let part_header = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 700.0 - 12.0,
        ..column_seg("ALGEMENE BEPALINGEN", 262.0, 71.0, 700.0)
    };
    let heading = SegmentData {
        is_bold: true,
        font_size: 12.0,
        height: 12.0,
        y: 683.0 - 12.0,
        ..column_seg(
            "ARTIKEL 1. TOEPASSELIJKHEID VAN DE INKOOPVOORWAARDEN",
            72.0,
            330.0,
            683.0,
        )
    };

    let paragraphs = segments_to_paragraphs(
        vec![part_header, heading],
        &[(12.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "the keyword-numbered heading must open its own element"
    );
    assert_eq!(paragraph_segment_text(&paragraphs[0]), "ALGEMENE BEPALINGEN");
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "ARTIKEL 1. TOEPASSELIJKHEID VAN DE INKOOPVOORWAARDEN"
    );
}

/// GH#1615. A numbered heading whose title does not fit on one line is set with
/// a hanging indent: the number at the margin, the title to its right, and the
/// overflow resuming at the TITLE's left edge. `follows_section` closed the
/// element after the first line anyway, because `heading_wraps_onto` compares
/// RIGHT edges and a wrap's last line is short by definition.
///
/// Geometry from the reporter's page 1, verbatim (PDF user space):
///
/// ```text
/// 5.7.3                                     x 48.24
/// Roof terminal combined duct vertical and  x 83.64  y 774.96
/// twin pipe duct vertical                   x 83.64  y 762.24
/// ```
#[test]
fn a_wrapped_numbered_heading_keeps_its_second_line() {
    let segments = vec![
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("5.7.3", 48.24, 30.0, 774.96)
        },
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("Roof terminal combined duct vertical and", 83.64, 211.0, 774.96)
        },
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("twin pipe duct vertical", 83.64, 114.0, 762.24)
        },
    ];
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    assert_eq!(paragraphs.len(), 1, "the heading and its own wrap are one element");
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "5.7.3 Roof terminal combined duct vertical and twin pipe duct vertical"
    );
}

/// GH#1615's own control, page 3 of the same reproducer. Identical heading,
/// identical fonts, identical line pitch -- the ONLY difference is that the
/// following line starts at the margin (x 48.24) rather than the title's left
/// edge (x 83.64), because it is body text and not a wrap. It must still split.
#[test]
fn a_numbered_heading_followed_by_margin_aligned_body_still_splits() {
    let segments = vec![
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("5.7.5", 48.24, 30.0, 774.96)
        },
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("Roof terminal combined duct vertical and", 83.64, 211.0, 774.96)
        },
        SegmentData {
            is_bold: true,
            font_size: 11.04,
            ..column_seg("The appliance category is C33 for this duct.", 48.24, 216.0, 762.24)
        },
    ];
    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);
    assert_eq!(paragraphs.len(), 2, "body text at the margin is not the heading's wrap");
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "5.7.5 Roof terminal combined duct vertical and"
    );
}

/// GH#1637: `heading_wrap_chain_open`'s closing term (added by GH#1634 /
/// `8681d72ec`) still required `!heading_wraps_onto(prev, line)`, which compares
/// RIGHT edges. A hanging-indent wrap's own last line is short by definition, and
/// so is a run-in sub-heading at the margin beneath it -- when the two happen to
/// end within `HEADING_WRAP_RIGHT_EDGE_TOLERANCE_FONT_FACTOR` of each other, the
/// heading looks like it is "still wrapping" and never closes, pulling the
/// sub-heading and the body under it in as well.
///
/// Geometry transcribed from the issue's real-manual measurement (PDF user space,
/// y descending down the page): the wrap ends at x 133.1, the run-in beneath it
/// ends at x 114.2 -- 18.9pt apart at 10.5pt, inside the 21pt tolerance.
#[test]
fn wrapped_heading_closes_even_when_the_run_in_beneath_it_shares_its_right_edge() {
    let segments = vec![
        column_seg("4.4.2", 45.4, 30.0, 700.0),
        column_seg(
            "Opdeling CV-installatie in groepen bij aanwezigheid extra",
            80.8,
            245.7,
            700.0,
        ),
        column_seg("warmtebron", 81.4, 51.7, 685.5),
        column_seg("Werkingsprincipe", 45.4, 68.8, 657.0),
        column_seg(
            "Indien de kamerthermostaat het toestel uitschakelt doordat de temperatuur is bereikt",
            45.4,
            244.2,
            642.5,
        ),
    ];
    let segments: Vec<SegmentData> = segments
        .into_iter()
        .map(|mut segment| {
            segment.font_size = 10.5;
            segment.height = 10.5;
            segment
        })
        .collect();

    let paragraphs = blocks_to_paragraphs(segments, &[], &[]);

    assert_eq!(
        paragraphs.len(),
        2,
        "the wrapped heading must close before the run-in sub-heading and body beneath it"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "4.4.2 Opdeling CV-installatie in groepen bij aanwezigheid extra warmtebron"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "Werkingsprincipe Indien de kamerthermostaat het toestel uitschakelt doordat de temperatuur is bereikt"
    );
}

/// GH#1650 page 1. A numbered section heading set in the HEADING font (12pt,
/// bold) wraps onto a second, unnumbered line at the page margin -- no
/// hanging indent, so neither of `follows_section`'s two existing exemptions
/// can see the wrap: `heading_continuation_is_hanging_indent` fails at its
/// first test (no indent), and `heading_wraps_onto` compares the two lines'
/// RIGHT edges, which a wrap's short last line never matches (144.7pt apart
/// here against a 24pt tolerance). The same pair set in the BODY font already
/// survives via GH#1605's merge-pass exemption, which never runs here because
/// `finalize_paragraph` has already classified this pair as a heading by font
/// size before that pass sees it.
///
/// `crossed_gap` is the second, independent break term: the heading's own
/// 16.8pt pitch outruns the page's 10.56pt body leading (threshold 15.84pt),
/// so even a `follows_section` that accepted the pair would still be cut here.
/// Geometry transcribed from the issue (reproducer page 1, PDF user space).
#[test]
fn wrapped_numbered_heading_in_heading_font_keeps_its_second_line() {
    let segments = vec![
        narrow_body_seg(
            "Lead-in prose above the section, at the body's own pitch",
            64.34,
            230.0,
            900.0,
        ),
        narrow_body_seg(
            "continuing one more line before the heading begins",
            64.34,
            230.0,
            889.44,
        ),
        heading_seg("Section 6. Maintenance and support of", 64.34, 220.04, 800.0),
        heading_seg("software", 64.34, 49.34, 783.2),
        narrow_body_seg(
            "The provisions in this section 'Maintenance and support of",
            64.34,
            234.34,
            772.64,
        ),
        narrow_body_seg(
            "software' apply, apart from the general provisions",
            64.34,
            220.0,
            762.08,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(
        segments,
        &[(12.0, Some(1)), (8.0, None)],
        &gap_ys,
        &TextRepairWitnesses::default(),
    );

    let title_paragraph = paragraphs
        .iter()
        .find(|p| paragraph_segment_text(p).starts_with("Section 6."))
        .expect("the numbered heading must produce a paragraph");
    assert_eq!(
        paragraph_segment_text(title_paragraph),
        "Section 6. Maintenance and support of software",
        "GH#1650: a heading-font wrap must keep its second line, the same as a body-font one does"
    );
}

/// GH#1650 page 2, the reporter's own control: the identical pair, set in the
/// BODY font (8pt bold) rather than the heading font, is GH#1605's shape and
/// already comes out whole via the merge-pass exemption. Must keep working
/// after the grouper-side fix for the heading-font case above.
#[test]
fn wrapped_numbered_heading_in_body_font_keeps_its_second_line() {
    let segments = vec![
        SegmentData {
            is_bold: true,
            ..narrow_body_seg("Section 6. Maintenance and support of", 64.34, 220.04, 800.0)
        },
        SegmentData {
            is_bold: true,
            ..narrow_body_seg("software", 64.34, 49.34, 789.44)
        },
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(
        segments,
        &[(12.0, Some(1)), (8.0, None)],
        &gap_ys,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        1,
        "GH#1605 control: a body-font wrapped numbered heading must stay one element"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "Section 6. Maintenance and support of software"
    );
}

/// GH#1650 page 3. A hanging-indent numbered heading (`Article 15` at the
/// margin, `Termination of the` indented) already passes `follows_section`'s
/// existing `heading_continuation_is_hanging_indent` exemption -- the trace in
/// the issue confirms it -- but is still cut, because `crossed_gap` is not
/// exempted by any of the three continuation tests: the heading's 16.8pt pitch
/// outruns the surrounding body's 10.56pt leading (threshold 15.84pt) the same
/// way it does on page 1. This isolates term 2 from term 1.
#[test]
fn hanging_indent_numbered_heading_survives_its_own_leading() {
    let segments = vec![
        narrow_body_seg(
            "Lead-in prose above the article, at the body's own pitch",
            64.34,
            230.0,
            900.0,
        ),
        narrow_body_seg(
            "continuing one more line before the article begins",
            64.34,
            230.0,
            889.44,
        ),
        heading_seg("Article 15", 64.34, 50.0, 869.44),
        heading_seg("Termination of the", 142.34, 140.0, 869.44),
        heading_seg("agreement for breach", 142.34, 120.0, 852.64),
        narrow_body_seg(
            "The provisions in this article apply from the effective",
            64.34,
            230.0,
            828.16,
        ),
        narrow_body_seg("date of this agreement, unless stated otherwise", 64.34, 230.0, 817.6),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(
        segments,
        &[(12.0, Some(1)), (8.0, None)],
        &gap_ys,
        &TextRepairWitnesses::default(),
    );

    let title_paragraph = paragraphs
        .iter()
        .find(|p| paragraph_segment_text(p).starts_with("Article 15"))
        .expect("the numbered heading must produce a paragraph");
    assert_eq!(
        paragraph_segment_text(title_paragraph),
        "Article 15 Termination of the agreement for breach",
        "GH#1650: crossed_gap must not cut a continuation follows_section already accepted"
    );
}

/// GH#1650 page 4, the required control: a COMPLETE short numbered heading
/// (one line, does not fill its column) followed by a separate, unrelated
/// bold line must stay two elements. The heading stops 43.37pt short of its
/// right edge matching the next line's, so `heading_wraps_onto` already
/// rejects it; the heading also stops well short of the body column beneath
/// it (124pt in the issue's own numbers), so the new `heading_continuation_at_margin`
/// exemption must reject it too, or every complete heading followed by
/// another bold line would be welded together.
#[test]
fn complete_numbered_heading_followed_by_unrelated_bold_line_still_splits() {
    let segments = vec![
        heading_seg("Section 4. Software", 64.34, 110.7, 800.0),
        heading_seg("eIDAS and related services", 64.34, 154.07, 783.2),
        narrow_body_seg("Software as defined in this section covers all", 64.34, 234.34, 772.64),
        narrow_body_seg(
            "licensed components delivered under this agreement",
            64.34,
            220.0,
            762.08,
        ),
    ];
    let gap_ys = compute_paragraph_gap_ys(&segments);
    let paragraphs = segments_to_paragraphs(
        segments,
        &[(12.0, Some(1)), (8.0, None)],
        &gap_ys,
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        3,
        "GH#1650 control: a complete heading, an unrelated bold line, and body text must stay separate"
    );
    assert_eq!(paragraph_segment_text(&paragraphs[0]), "Section 4. Software");
    assert_eq!(paragraph_segment_text(&paragraphs[1]), "eIDAS and related services");
}

/// GH#1740. A numbered heading set in italic, at the body's own size, that
/// wraps TWICE (three visual lines) was closed after its second line: the
/// count-based `heading_absorbed_one_wrap` (`visual_line_count(&current_lines)
/// == 2`) stopped applying once a third line made the element no longer "a
/// single visual line plus one wrap", so `follows_section` cut it a line
/// early and the orphaned third line was then welded to the body paragraph
/// beneath it (nothing else separates them: same font size, same weight,
/// only italic differs, and the paragraph-gap detector never sees the 21pt
/// seam on a two-column page). Geometry transcribed verbatim from the
/// issue's own trace (PDF user space, right column x 306.6-557.7, 8pt
/// Helvetica/Helvetica-Oblique, 21pt from the heading's last baseline to the
/// body's first, whose first line is indented 12pt and opens capitalised).
#[test]
fn numbered_heading_wrapping_twice_stays_whole_and_splits_from_body() {
    let heading_line_1 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "3.1. Increased frequency of T cells exhibiting pro-inflammatory responses",
            306.6,
            245.1,
            428.9,
        )
    };
    let heading_line_2 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "in both ileal continuous Peyer's patch and jejunal discrete Peyer's patch of",
            306.6,
            245.1,
            418.4,
        )
    };
    let heading_line_3 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg("vaccinated-challenged calves", 306.6, 95.2, 408.0)
    };
    let body_line_1 = SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "IFN- and TNF-secreting T helper and cytotoxic T cells have been",
            318.6,
            239.1,
            387.0,
        )
    };
    let body_line_2 = SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "shown to play important roles in the control of intracellular bacterial",
            306.6,
            251.1,
            376.55,
        )
    };

    let paragraphs = blocks_to_paragraphs(
        vec![heading_line_1, heading_line_2, heading_line_3, body_line_1, body_line_2],
        &[],
        &[],
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "the twice-wrapped heading must be its own element, separate from the body"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "3.1. Increased frequency of T cells exhibiting pro-inflammatory responses in both ileal \
         continuous Peyer's patch and jejunal discrete Peyer's patch of vaccinated-challenged calves",
        "the heading must survive whole, all three of its lines, with no body text welded to it"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "IFN- and TNF-secreting T helper and cytotoxic T cells have been shown to play important \
         roles in the control of intracellular bacterial",
        "the body must be a separate element, not fused to the heading's last line"
    );
}

/// GH#1740 control, one-wrap shape (the reproducer's page 3 / GH#1634): the
/// same column geometry and pitch, but the heading wraps only ONCE before the
/// body begins. `heading_wrap_chain_open` must still close it -- the fix must
/// not require a SECOND wrap to trigger the closing term.
#[test]
fn numbered_heading_wrapping_once_still_splits_from_body_after_the_twice_wrapped_fix() {
    let heading_line_1 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg("3.3. Increased frequency of central memory", 306.6, 245.1, 428.9)
    };
    let heading_line_2 = SegmentData {
        is_italic: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg("cells in ileum and jejunum Peyer's patches", 306.6, 95.2, 418.4)
    };
    let body_line_1 = SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "IFN- and TNF-secreting T helper and cytotoxic T cells have been",
            318.6,
            239.1,
            397.4,
        )
    };

    let paragraphs = blocks_to_paragraphs(vec![heading_line_1, heading_line_2, body_line_1], &[], &[]);

    assert_eq!(
        paragraphs.len(),
        2,
        "GH#1634 control: a one-wrap heading must still be its own element after the GH#1740 fix"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "3.3. Increased frequency of central memory cells in ileum and jejunum Peyer's patches"
    );
}

/// 2026-13845's lettered subsections are italic at the body's size, weight and pitch, so
/// only the change to upright type separates `B. Motor Vehicle Emissions Budgets and
/// Transportation Conformity` from the body beneath it.
#[test]
fn italic_lettered_heading_splits_from_the_upright_body_beneath_it() {
    let paragraphs = blocks_to_paragraphs(
        vec![
            italic_column_seg("B. Motor Vehicle Emissions Budgets and", 306.0, 160.0, 500.0),
            italic_column_seg("Transportation Conformity", 306.0, 110.0, 489.0),
            column_seg("Under the CAA, States are required to submit, at", 318.0, 160.0, 478.0),
            column_seg("various times, control strategy SIP revisions and", 306.0, 172.0, 467.0),
        ],
        &[],
        &[],
    );

    assert_eq!(paragraphs.len(), 2, "heading and body must be separate: {paragraphs:?}");
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "B. Motor Vehicle Emissions Budgets and Transportation Conformity"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[1]),
        "Under the CAA, States are required to submit, at various times, control strategy SIP revisions and"
    );
}

/// An italic lettered item that ends in a full stop is a sentence, not a heading, and keeps
/// the upright line that continues it.
#[test]
fn italic_lettered_sentence_keeps_its_upright_continuation() {
    let paragraphs = blocks_to_paragraphs(
        vec![
            italic_column_seg("A. The applicant files the form.", 306.0, 160.0, 500.0),
            column_seg("The agency then reviews the submission", 306.0, 160.0, 489.0),
        ],
        &[],
        &[],
    );

    assert_eq!(paragraphs.len(), 1, "the item stays one element: {paragraphs:?}");
}

/// GH#1740 control, the reproducer's page 4: the same three-line heading as
/// above, set in BOLD rather than italic. `bold_change` already separates the
/// heading from the body regardless of this fix; the point of this control is
/// that the fix must not stop the grouper from keeping the heading's own
/// three lines together in one pass, without depending on the merge pass to
/// reunite an orphaned third line the way it had to before GH#1740.
#[test]
fn numbered_heading_wrapping_twice_in_bold_still_splits_from_body() {
    let heading_line_1 = SegmentData {
        is_bold: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "3.1. Increased frequency of T cells exhibiting pro-inflammatory responses",
            306.6,
            245.1,
            428.9,
        )
    };
    let heading_line_2 = SegmentData {
        is_bold: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "in both ileal continuous Peyer's patch and jejunal discrete Peyer's patch of",
            306.6,
            245.1,
            418.4,
        )
    };
    let heading_line_3 = SegmentData {
        is_bold: true,
        font_size: 8.0,
        height: 8.0,
        ..column_seg("vaccinated-challenged calves", 306.6, 95.2, 408.0)
    };
    let body_line_1 = SegmentData {
        font_size: 8.0,
        height: 8.0,
        ..column_seg(
            "IFN- and TNF-secreting T helper and cytotoxic T cells have been",
            318.6,
            239.1,
            387.0,
        )
    };

    let paragraphs = blocks_to_paragraphs(
        vec![heading_line_1, heading_line_2, heading_line_3, body_line_1],
        &[],
        &[],
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "GH#1740 control (bold): the twice-wrapped heading must stay whole, separate from the body"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "3.1. Increased frequency of T cells exhibiting pro-inflammatory responses in both ileal \
         continuous Peyer's patch and jejunal discrete Peyer's patch of vaccinated-challenged calves"
    );
}

/// GH#1608 page 9: with the predicate blind to the keyword form, a run of
/// such headings has no break signal at all and collapses into one element --
/// the exact failure the `starts_section` term exists to prevent.
#[test]
fn a_run_of_keyword_numbered_headings_does_not_collapse() {
    let lines = [
        "ARTIKEL 1. TOEPASSELIJKHEID",
        "ARTIKEL 2. TOTSTANDKOMING",
        "ARTIKEL 3. PRIJZEN",
    ];
    let segments = lines
        .iter()
        .enumerate()
        .map(|(index, text)| {
            let baseline = 700.0 - 17.0 * index as f32;
            SegmentData {
                is_bold: true,
                font_size: 12.0,
                height: 12.0,
                y: baseline - 12.0,
                ..column_seg(text, 72.0, 180.0, baseline)
            }
        })
        .collect();

    let paragraphs = segments_to_paragraphs(segments, &[(12.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(paragraphs.len(), 3, "each heading in the run must be its own element");
    for (index, expected) in lines.iter().enumerate() {
        assert_eq!(paragraph_segment_text(&paragraphs[index]), *expected);
    }
}

/// The negative control for the two tests above: prose that opens with the
/// same keyword and the same number must NOT gain a paragraph break, or the
/// widening would shred body text wherever a sentence starts `Artikel 12 ...`.
#[test]
fn prose_opening_with_a_keyword_and_a_number_keeps_its_paragraph() {
    let first = SegmentData {
        font_size: 12.0,
        height: 12.0,
        y: 700.0 - 12.0,
        ..column_seg("Artikel 12 van de wet is van toepassing", 72.0, 240.0, 700.0)
    };
    let second = SegmentData {
        font_size: 12.0,
        height: 12.0,
        y: 683.0 - 12.0,
        ..column_seg("en dus geldt het volgende voor deze overeenkomst", 72.0, 250.0, 683.0)
    };

    let paragraphs = segments_to_paragraphs(
        vec![first, second],
        &[(12.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        1,
        "prose beginning with a keyword and a number is not a heading"
    );
}

/// GH#1609: the numbered-heading break terms tested a predicate against a single
/// SEGMENT, so a heading set with a hanging number -- `"3.1.7"` and its title on
/// one baseline, two spans -- never looked like a numbered heading and was left to
/// the ordinary paragraph-gap rule, which needs more than ordinary line pitch. The
/// heading was welded into the body beneath it.
#[test]
fn hanging_number_heading_is_a_paragraph_boundary() {
    let number = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 700.0 - 9.0,
        ..column_seg("3.1.7", 104.42, 20.0, 700.0)
    };
    let title = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 700.0 - 9.0,
        ..column_seg("Innovatie/ontwikkelingen", 161.06, 100.0, 700.0)
    };
    let body = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 688.0 - 9.0,
        ..column_seg(
            "innovatie ontwikkelingen toekomstige verwachten gebied product",
            104.42,
            380.0,
            688.0,
        )
    };

    let paragraphs = segments_to_paragraphs(
        vec![number, title, body],
        &[(9.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "a hanging-number heading must open its own element"
    );
    assert_eq!(paragraph_segment_text(&paragraphs[0]), "3.1.7 Innovatie/ontwikkelingen");
}

/// The single-span control for the test above: same strings, same baselines, one
/// span. It passed before the fix and must keep passing after it.
#[test]
fn single_span_numbered_heading_is_still_a_paragraph_boundary() {
    let heading = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 700.0 - 9.0,
        ..column_seg("3.1.7 Innovatie/ontwikkelingen", 104.42, 156.64, 700.0)
    };
    let body = SegmentData {
        font_size: 9.0,
        height: 9.0,
        y: 688.0 - 9.0,
        ..column_seg(
            "innovatie ontwikkelingen toekomstige verwachten gebied product",
            104.42,
            380.0,
            688.0,
        )
    };

    let paragraphs = segments_to_paragraphs(
        vec![heading, body],
        &[(9.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        2,
        "a single-span numbered heading must open its own element"
    );
}

/// The wrap control for #1467: a numbered heading long enough to reach the
/// column's right edge, continuing onto a second, unnumbered physical line,
/// must stay ONE element -- splitting a heading from its own wrapped tail
/// would be worse than the original defect. This is what
/// `heading_wraps_onto` exists to rule out: without it, `follows_section`
/// would fire on every numbered heading regardless of whether the next line
/// is unrelated content or the heading's own continuation, and this
/// specific line pair -- same font, same weight, same one-line-height
/// spacing as the #1467 defect -- would be split into two paragraphs.
#[test]
fn heading_wrapping_onto_its_next_line_stays_one_paragraph() {
    let heading_start = column_seg(
        "1.1.1 Een Zeer Lange Sectietitel Die Helemaal Doorloopt Tot De",
        72.0,
        460.0,
        700.0,
    );
    let heading_continuation = column_seg("Rechterkantlijn Van Deze Kolom", 72.0, 450.0, 684.0);

    let paragraphs = segments_to_paragraphs(
        vec![heading_start, heading_continuation],
        &[(11.0, None)],
        &[],
        &TextRepairWitnesses::default(),
    );

    assert_eq!(
        paragraphs.len(),
        1,
        "a heading wrapping onto its own next line must not be split from itself"
    );
}

/// The prose control for #1467: three ordinary wrapped lines with no
/// numbering and no sentence terminator must stay ONE paragraph, exactly as
/// before this change -- `follows_section` never fires here because
/// `is_numbered_section_heading` is false for all three lines.
#[test]
fn wrapped_prose_lines_without_a_terminator_stay_one_paragraph() {
    let segments = vec![
        body_line_seg("The committee reviewed the annual budget", 700.0),
        body_line_seg("report and discussed the proposed changes", 686.0),
        body_line_seg("before adjourning the meeting for the day", 672.0),
    ];

    let paragraphs = segments_to_paragraphs(segments, &[(11.0, None)], &[], &TextRepairWitnesses::default());

    assert_eq!(
        paragraphs.len(),
        1,
        "wrapped prose with no sentence terminator must stay one paragraph"
    );
    assert_eq!(
        paragraph_segment_text(&paragraphs[0]),
        "The committee reviewed the annual budget report and discussed the proposed changes \
         before adjourning the meeting for the day"
    );
}

/// Helper: one segment of a hanging-indent column, 11pt on an 11pt line.
/// GH#1616: a reconstructed grid need not span every printed column inside its own
/// bounding box. The runs in the columns it left out were dropped from the prose flow
/// and never reached a cell, so they were deleted from the document.
///
/// The shape measured on the reporter's page 51: a four-column fault-finding grid
/// (cause / `Nee` / `Ja` / remedy) reconstructed with two columns over a bbox spanning
/// all four, x 48.00 .. 555.24.
#[test]
fn a_table_bbox_does_not_delete_text_its_grid_leaves_out() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 48.0,
            y0: 312.48,
            x1: 555.24,
            y1: 405.28,
        },
        [vec![
            "Ja  Ja",
            "Controleer de ontsteekpenafstand. Controleer de afstelling, zie § 7.10 Gas-luchtregeling.",
        ]],
    )];
    let segments = vec![
        column_seg("Ja", 300.0, 12.0, 380.0),
        column_seg("Controleer de ontsteekpenafstand.", 340.0, 180.0, 380.0),
        column_seg("Onjuiste ontsteekafstand.", 52.0, 140.0, 380.0),
        column_seg("Nee", 250.0, 20.0, 366.0),
        column_seg("Zwakke vonk.", 52.0, 70.0, 340.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec![
            "Onjuiste ontsteekafstand.".to_string(),
            "Nee".to_string(),
            "Zwakke vonk.".to_string(),
        ],
        "runs the grid does not carry must survive; the two it does carry are suppressed"
    );
}

/// GH#1616's first fix compared whitespace-collapsed text, which a grid's own cell boundaries
/// defeat: one printed line commonly spans several cells and a wrapped cell inserts separators
/// the printed run does not have. On `issue-912` the table's own rows came back a second time
/// as prose -- 81 extra word instances in 263, precision 0.984 -> 0.692 with recall unmoved.
///
/// Geometry here is taken from that page: a ledger row rendered as one run, reconstructed into
/// two cells that split it mid-list and add a stray separator comma.
#[test]
fn should_suppress_a_printed_run_the_grid_split_across_two_cells() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 48.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [vec!["Chq. No. 085900 BILL NO.133, 132,", "139, ,138, 143, 140,"]],
    )];
    let segments = vec![
        column_seg(
            "Chq. No. 085900 BILL NO.133, 132, 139,138, 143, 140,",
            60.0,
            400.0,
            350.0,
        ),
        column_seg("Being payment against a bill the grid omits", 60.0, 400.0, 320.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["Being payment against a bill the grid omits".to_string()],
        "a run the grid carries across a cell boundary must not be emitted again as prose"
    );
}

/// The other half of the same invariant, and the reason the geometric test cannot
/// simply be dropped: text a table DOES carry must still be suppressed, or every
/// table's contents are emitted twice.
#[test]
fn a_table_still_suppresses_the_prose_copy_of_its_own_cells() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 48.0,
            y0: 300.0,
            x1: 500.0,
            y1: 400.0,
        },
        [vec!["Mogelijke oorzaken:", "Oplossing:"]],
    )];
    let segments = vec![
        column_seg("Mogelijke oorzaken:", 52.0, 100.0, 380.0),
        column_seg("Oplossing:", 300.0, 60.0, 380.0),
    ];
    assert!(
        filter_segments_by_table_bboxes(segments, &coverage).is_empty(),
        "a covered run the grid carries is still suppressed"
    );
}

/// #2171: an item number is a short digit run, and the same digits occur across the seam of
/// two unrelated numeric cells (`15,000.00` + `10.00` -> `15000001000`). A concatenation
/// search treated that as the grid carrying the number and deleted it from the prose.
#[test]
fn a_short_run_is_not_carried_by_digits_straddling_two_cells() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [vec!["15,000.00", "10.00"], vec!["070030", "LEAD COMPLIANCE PLAN"]],
    )];
    let segments = vec![
        column_seg("0001", 40.0, 20.0, 380.0),
        column_seg("10.00", 300.0, 30.0, 380.0),
        column_seg("LEAD COMPLIANCE PLAN", 120.0, 120.0, 360.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["0001".to_string()],
        "only the number the grid does not hold survives; words it holds are still suppressed"
    );
}

/// A superscript marker or a multiplication sign splits one printed cell into separate segments,
/// while the grid holds the cell whole. Each piece is a short run inside one cell, so it is the
/// grid's text, not a second copy to emit as prose.
#[test]
fn a_short_piece_of_one_cell_is_carried_by_that_cell() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [
            vec!["PICCOLO21", "854\u{d7}480 and 1920\u{d7}1080", "ASU-Mayo17"],
            vec!["KUMC22", "various"],
            vec!["Wei Yang", "Counsel"],
            vec!["COVID 19 cases", "Q 4"],
            vec!["A 1", "total"],
            vec!["1.0", "13,000"],
        ],
    )];
    let segments = vec![
        column_seg("PICCOLO", 40.0, 40.0, 380.0),
        column_seg("21", 82.0, 6.0, 383.0),
        column_seg("854", 300.0, 14.0, 380.0),
        column_seg("480", 318.0, 14.0, 380.0),
        column_seg("22", 82.0, 6.0, 363.0),
        column_seg("Wei Y", 40.0, 30.0, 340.0),
        column_seg("COVID-19", 40.0, 40.0, 335.0),
        column_seg("Q4", 40.0, 10.0, 330.0),
        column_seg("A1", 40.0, 10.0, 325.0),
        column_seg("ASU-Mayo", 40.0, 30.0, 320.0),
        column_seg("0", 40.0, 6.0, 315.0),
        column_seg("000", 40.0, 18.0, 310.0),
        column_seg("0001", 40.0, 20.0, 350.0),
    ];
    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();
    assert_eq!(
        kept,
        vec![
            "Wei Y".to_string(),
            "COVID-19".to_string(),
            "Q4".to_string(),
            "A1".to_string(),
            "0".to_string(),
            "000".to_string(),
            "0001".to_string()
        ],
        "a run that cuts through a cell's word is not that cell's text, and neither is one no cell holds"
    );
}

/// TeX prints `8.63%` as three touching runs, `8` (CMR) `.` (CMMI) `63%` (CMR), while the grid
/// holds the cell whole. The digits were emitted again as prose (`8 63%`) beside the table.
#[test]
fn should_suppress_a_number_printed_as_touching_integer_point_and_fraction_runs() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [
            vec!["ESG Indifference", "8.63%", "0.77"],
            vec!["Sustain (N)", "9.52%", "0.78"],
        ],
    )];
    let segments = vec![
        column_seg("8", 175.0, 5.5, 380.0),
        column_seg(".", 180.5, 3.0, 380.0),
        column_seg("63%", 183.5, 20.0, 380.0),
        column_seg("0.77", 221.0, 19.0, 380.0),
        column_seg("8", 400.0, 5.5, 360.0),
        column_seg("9", 175.0, 5.5, 350.0),
        column_seg(".", 185.5, 3.0, 350.0),
        column_seg("52%", 188.5, 20.0, 350.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["8".to_string(), "9".to_string(), "52%".to_string()],
        "a touching split number is carried as a whole; a lone or gapped piece of a cell number is not"
    );
}

/// tiny.pdf: the `Te` kerning pair splits `Body Temperature` into `Body T` and `emperature`,
/// `e` starting 1.2pt before `T` ends. The long piece matched its row, but `Body T` ends in a
/// letter that is no cell word and was emitted again as prose after the table.
#[test]
fn should_suppress_a_cell_word_split_by_a_kerning_pair() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 72.5,
            y0: 537.5,
            x1: 540.5,
            y1: 632.5,
        },
        [
            vec!["Name", "Celsius", "Fahrenheit"],
            vec!["Body Temperature", "37", "98.6"],
        ],
    )];
    let segments = vec![
        column_seg("Body T", 77.25, 34.83, 545.0),
        column_seg("emperature", 110.85, 56.2, 545.0),
        column_seg("37", 233.25, 12.2, 545.0),
        column_seg("Body T", 77.25, 34.83, 600.0),
        column_seg("ail", 130.0, 15.0, 600.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec!["Body T".to_string(), "ail".to_string()],
        "a kerning-split cell word is carried as a whole; a piece with a word gap after it is not"
    );
}

/// An exhibit row's `Wei Ya Culture Communication Co.` is printed as `W`, `ei Y` and a run that
/// goes on to further words. Only a run that is the rest of one word completes a kerning split;
/// the multi-word run is matched as row text on its own and the pieces left of it stay prose.
#[test]
fn should_keep_the_left_piece_when_the_right_run_goes_on_to_further_words() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 16.0,
            y0: 537.5,
            x1: 540.5,
            y1: 632.5,
        },
        [vec!["10.11", "Fujian Wei Ya Culture Communication Co."]],
    )];
    let segments = vec![
        column_seg("ei Y", 77.25, 34.83, 545.0),
        column_seg("a Culture Communication Co.", 110.45, 120.0, 545.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(kept, vec!["ei Y".to_string()]);
}

/// Xerox AltaLink user guide, page 239: a row starts a new run at each kerned pair. The grid holds the
/// whole words, so no run of the row is printed again; the same letters away from the table stay (#4623).
#[test]
fn should_suppress_a_row_that_starts_a_new_run_at_each_kerned_pair() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 72.5,
            y0: 537.5,
            x1: 540.5,
            y1: 632.5,
        },
        [
            vec!["3. To set the command for your", "10"],
            vec!["Fax Overview", "300"],
        ],
    )];
    let segments = vec![
        column_seg("T", 90.0, 6.7, 600.0),
        column_seg("o set the command f", 95.6, 100.0, 600.0),
        column_seg("or your", 195.3, 35.0, 600.0),
        column_seg("F", 90.0, 6.7, 545.0),
        column_seg("ax Overview", 96.0, 60.0, 545.0),
        column_seg("T", 90.0, 6.7, 500.0),
    ];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(kept, vec!["T".to_string()]);
}

/// An identifier `10.11` printed as `10.1` and `1`: touching digits are no kerning pair, so the
/// identifier's runs stay as they were printed.
#[test]
fn should_keep_the_left_run_of_touching_digit_runs() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 16.0,
            y0: 537.5,
            x1: 540.5,
            y1: 632.5,
        },
        [vec!["10.11", "Agreement"]],
    )];
    let segments = vec![column_seg("10.1", 17.0, 15.7, 545.0), column_seg("1", 32.5, 4.0, 545.0)];

    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &coverage)
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(kept, vec!["10.1".to_string(), "1".to_string()]);
}

/// A whole-table word set has no order, so a long run carried by it alone deleted a sentence
/// whose words each occur in some cell.
#[test]
fn a_long_run_is_not_carried_by_words_scattered_across_the_table() {
    let sentence = "Subtract line 27 from line 26. If less than zero, enter -0-";
    let segments = vec![column_seg(sentence, 40.0, 400.0, 380.0)];
    let kept: Vec<String> = filter_segments_by_table_bboxes(segments, &form_line_coverage())
        .into_iter()
        .map(|seg| seg.text)
        .collect();

    assert_eq!(
        kept,
        vec![sentence.to_string()],
        "a sentence no row holds must survive even when each of its words is a cell word"
    );
}

#[test]
fn a_short_cell_word_and_a_long_run_inside_one_row_are_still_carried() {
    let segments = vec![
        column_seg("27", 40.0, 12.0, 380.0),
        column_seg("If less than zero, enter -0-", 120.0, 200.0, 360.0),
    ];
    assert!(
        filter_segments_by_table_bboxes(segments, &form_line_coverage()).is_empty(),
        "a short whole cell word and a long run one row holds are both table text"
    );
}

/// The layout grid can split one line over a row's cells out of order (here its two halves sit
/// in swapped cells, so the run is broken); the row still holds every word, so the prose copy
/// is a duplicate.
#[test]
fn a_long_run_is_carried_by_one_row_holding_its_words_out_of_order() {
    let coverage = vec![TableCoverage::from_rows(
        crate::types::BoundingBox {
            x0: 30.0,
            y0: 300.0,
            x1: 560.0,
            y1: 400.0,
        },
        [
            vec![
                "Federal Register / Tuesday, April 28, 2026",
                "Vol. 91, No. 81 / Notices",
            ],
            vec!["Agency", "Docket"],
        ],
    )];
    let segments = vec![column_seg(
        "Federal Register / Vol. 91, No. 81 / Tuesday, April 28, 2026 / Notices",
        40.0,
        400.0,
        380.0,
    )];
    assert!(
        filter_segments_by_table_bboxes(segments, &coverage).is_empty(),
        "a long line whose words are all whole cell words of one row is table text"
    );
}

fn merged_scan_page(second_read_counts: bool) -> Vec<SegmentData> {
    let mut page = Vec::new();
    for index in 0..30 {
        page.push(role_seg(
            &format!("a first read body line {index:02}"),
            10.0,
            false,
            None,
        ));
    }
    for index in 0..3 {
        page.push(role_seg(&format!("Heading {index}"), 20.0, false, None));
    }
    for _ in 0..20 {
        let mut line = role_seg(&"a long line only the second read holds ".repeat(3), 20.0, false, None);
        if !second_read_counts {
            line.heading_text = Some(Box::from(""));
        }
        page.push(line);
    }
    page
}

fn heading_levels(page: Vec<SegmentData>) -> Vec<Option<u8>> {
    let (map, _) = build_heading_map(&[page], &[None], &[0], 3).expect("the heading map builds");
    map.into_iter().map(|(_, level)| level).collect()
}

/// The second read of a merged scan page adds body text: its lines add no block to the heading map.
#[test]
fn lines_only_the_second_read_holds_leave_the_heading_map_of_the_first_read() {
    assert!(
        heading_levels(merged_scan_page(false)).iter().any(Option::is_some),
        "the heading font keeps its level when the second read's lines are not counted"
    );
    assert!(
        heading_levels(merged_scan_page(true)).iter().all(Option::is_none),
        "control: counted, the second read's lines make the heading font the body font"
    );
}
